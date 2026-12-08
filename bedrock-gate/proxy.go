package main

// The gate as a proxy, for a game server in offline mode (online-mode=false in its
// server.properties) that only the gate reaches. The gate checks each player's Xbox account
// at its own door (verifyXbox), then logs in to the game server for them with their name
// and XUID, and relays the game both ways:
//
//   - a player whose address is open (DevHub says so: `check`) goes straight in, through
//     the gate, with the game server's own world data;
//   - a refused player first enters the gate's world, built from the game server's data (a
//     short login without spawning, `probe`), sees the form, and once their access is open
//     the gate logs in to the game server and switches them to its world in the same
//     connection: no transfer, so the game shows no loading screen of its own.
//
// Nothing runs on the game server: only that one setting.

import (
	"bufio"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha512"
	"encoding/base64"
	"errors"
	"fmt"
	"github.com/google/uuid"
	"log/slog"
	"math/big"
	"net"
	"reflect"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// control is DevHub's loopback address the gate asks about a player's access (-devhub).
var control string

// verifyXbox makes the gate check each player's Xbox account (tests turn it off: their
// clients sign their own login).
var verifyXbox = true

// xboxChecked is set once the gate's listener checks Xbox accounts: only then does it log in
// to a game server for a player (a name and XUID it hasn't checked could be anyone's).
var xboxChecked bool

// recheck is how often a proxied player's access is asked again: closed (from DevHub, or
// run out), the player goes back to the portal.
var recheck = 3 * time.Second

// check asks DevHub whether the address behind token may come in now, and where the game
// server answers. One line each way: "CHECK <token>", then "OPEN <host:port>",
// "CLOSED <host:port>" (refused, the game server is behind the gate) or "CLOSED" (not a
// game server the gate fronts: the player gets the message and the transfer, as before).
func check(token string) (upstream string, open bool, err error) {
	return ask("CHECK", token)
}

// ask sends DevHub one request about a ticket: CHECK, or LOGOUT (closes the address's access
// first); both answer as CHECK does.
func ask(verb, token string) (upstream string, open bool, err error) {
	if frontSecret != "" && token != "" {
		return frontAsk(verb, token, time.Now())
	}
	if control == "" || token == "" {
		return "", false, errors.New("no DevHub to ask")
	}
	c, err := net.DialTimeout("tcp", control, 3*time.Second)
	if err != nil {
		return "", false, err
	}
	defer c.Close()
	_ = c.SetDeadline(time.Now().Add(5 * time.Second))
	if _, err := fmt.Fprintf(c, "%s %s\n", verb, token); err != nil {
		return "", false, err
	}
	line, err := bufio.NewReader(c).ReadString('\n')
	if err != nil {
		return "", false, err
	}
	word, addr, _ := strings.Cut(strings.TrimSpace(line), " ")
	if addr != "" {
		if _, _, err := net.SplitHostPort(addr); err != nil {
			return "", false, fmt.Errorf("bad address %q", addr)
		}
	}
	switch word {
	case "OPEN":
		if addr == "" {
			return "", false, errors.New("no address")
		}
		return addr, true, nil
	case "CLOSED":
		return addr, false, nil
	}
	return "", false, fmt.Errorf("bad answer %q", word)
}

// renewMessage asks DevHub for the message again with a new link and QR code ("RENEW
// <token>", answered "MESSAGE <base64>").
func renewMessage(token string) (string, error) {
	if frontSecret != "" && token != "" {
		m, _, err := frontMessage("FRESH", token)
		return m, err
	}
	if control == "" || token == "" {
		return "", errors.New("no DevHub to ask")
	}
	c, err := net.DialTimeout("tcp", control, 3*time.Second)
	if err != nil {
		return "", err
	}
	defer c.Close()
	_ = c.SetDeadline(time.Now().Add(5 * time.Second))
	if _, err := fmt.Fprintf(c, "RENEW %s\n", token); err != nil {
		return "", err
	}
	line, err := bufio.NewReader(c).ReadString('\n')
	if err != nil {
		return "", err
	}
	b64, ok := strings.CutPrefix(strings.TrimSpace(line), "MESSAGE ")
	if !ok {
		return "", fmt.Errorf("bad answer %q", strings.TrimSpace(line))
	}
	m, err := base64.StdEncoding.DecodeString(b64)
	if err != nil {
		return "", err
	}
	return string(m), nil
}

// dialServer logs in to the game server (NetherNet, its own signaling on host:port) as the
// player: their name and XUID, signed by the gate (the game server, in offline mode, takes
// them as they are; the gate checked them).
// dataOnly: the dial ends with the world's data, before the game server spawns the player
// (spawnLater does the rest).
func dialServer(ctx context.Context, upstream string, player *minecraft.Conn, dataOnly bool) (*minecraft.Conn, error) {
	client := player.ClientData()
	if id := playerID(player.IdentityData()); id != "" {
		client.SelfSignedID = id
	}
	return dialAs(ctx, upstream, player.IdentityData(), client, playerKey(player.IdentityData()), dataOnly)
}

// spawnWait is how long a player's game waits for the game server's spawn before the gate
// opens the world anyway (StartGameHeld).
var spawnWait = 15 * time.Second

// spawnLater is the end of the game server's spawn sequence for a dial that stopped at the
// world's data (dialServer's dataOnly): the chunk radius asked now, and the player said
// initialised once the game server spawns them (its PlayStatus, which the relay hands to
// spawned and never passes on: the player's game had its own from the gate). The player's
// game opens the world meanwhile instead of waiting for the game server's chunks behind
// « Recherche du serveur » (4 to 10 s in BDS's log).
func spawnLater(server *minecraft.Conn) func(pk packet.Packet) bool {
	_ = server.WritePacket(&packet.RequestChunkRadius{ChunkRadius: 16, MaxChunkRadius: 16})
	_ = server.Flush()
	var once atomic.Bool
	return func(pk packet.Packet) bool {
		s, ok := pk.(*packet.PlayStatus)
		if !ok || s.Status != packet.PlayStatusPlayerSpawn || !once.CompareAndSwap(false, true) {
			return false
		}
		_ = server.WritePacket(&packet.SetLocalPlayerAsInitialised{EntityRuntimeID: server.GameData().EntityRuntimeID})
		_ = server.Flush()
		return true
	}
}

// playerID is the self-signed ID the gate logs a player in with: always the same for the
// same Xbox account, on any device. An offline game server finds a player's saved data
// (inventory, position) by this ID (the XUID being dropped), so it must be the account's
// and nobody else's: the probe, which logged in with the player's own ID, made the server
// load and save the player's data under a stranger who left at once (an empty inventory
// at each entry).
func playerID(id login.IdentityData) string {
	k := playerKey(id)
	if k == nil {
		return ""
	}
	h := sha512.Sum512(append(k.D.Bytes(), "devhub-self-signed-id"...))
	u, _ := uuid.FromBytes(h[:16])
	u[6] = u[6]&0x0f | 0x40
	u[8] = u[8]&0x3f | 0x80
	return u.String()
}

// gateKey is the gate's own lasting key (its NetherNet identity, kept in a file), set by run.
var gateKey *ecdsa.PrivateKey

// playerKey is the key the gate signs a player's logins with: always the same for the same
// Xbox account (and the seed of their self-signed ID, `playerID`). Derived from the gate's
// lasting key, so nobody else can sign as that player.
func playerKey(id login.IdentityData) *ecdsa.PrivateKey {
	who := id.XUID
	if who == "" {
		who = "identity:" + id.Identity
	}
	if gateKey == nil || who == "identity:" {
		return nil
	}
	curve := elliptic.P384()
	h := sha512.Sum512(append(append(gateKey.D.Bytes(), "devhub-player:"...), who...))
	n1 := new(big.Int).Sub(curve.Params().N, big.NewInt(1))
	d := new(big.Int).Mod(new(big.Int).SetBytes(h[:]), n1)
	d.Add(d, big.NewInt(1))
	k := &ecdsa.PrivateKey{D: d}
	k.PublicKey.Curve = curve
	k.PublicKey.X, k.PublicKey.Y = curve.ScalarBaseMult(d.FillBytes(make([]byte, 48)))
	return k
}

// dialAs logs in to the game server with this identity, signed with key (a new one if nil).
// dataOnly: ends once the world's data is known, without being spawned (the probe).
func dialAs(ctx context.Context, upstream string, identity login.IdentityData, client login.ClientData, key *ecdsa.PrivateKey, dataOnly bool) (*minecraft.Conn, error) {
	if key == nil {
		var err error
		if key, err = ecdsa.GenerateKey(elliptic.P384(), rand.Reader); err != nil {
			return nil, err
		}
	}
	id, err := nethernet.SelfSignedIdentity(key, identity.DisplayName)
	if err != nil {
		return nil, err
	}
	network := minecraft.NetherNet{Signaling: endpoint.NewClient(), Dialer: nethernet.Dialer{Identity: id}}
	return minecraft.Dialer{
		IdentityData:         identity,
		ClientData:           client,
		DisablePortFollowing: true,
		KeepXBLIdentityData:  true, // the game server gets the player's XUID, checked by the gate
		PrivateKey:           key,  // the same key as the NetherNet identity: the game server compares them
		GameDataOnly:         dataOnly,
	}.DialContextNetwork(ctx, network, "http://"+upstream)
}

// probe reads the game server's world data (its dimension, items and rules) by logging in
// without spawning: the gate's world is built from it, so that the switch only has to move
// the player. It logs in under a name of its own, not the player's: the game server could
// still hold the player's first login when the real one comes, and refuse it as a second.
func probe(upstream string, client login.ClientData) (minecraft.GameData, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	// Nothing of the player's that names them to the game server: with their self-signed ID,
	// the server would take the probe for the player (and save an empty inventory as theirs).
	client.SkinID, client.PlayFabID, client.SelfSignedID, client.DeviceID = "", "", "", ""
	// Without waiting to be spawned: the game server takes seconds to send the chunks around
	// the probe (4 to 10 s in BDS's log), while the player waits for the portal.
	c, err := dialAs(ctx, upstream, login.IdentityData{DisplayName: probeName()}, client, nil, true)
	if err != nil {
		return minecraft.GameData{}, err
	}
	data := c.GameData()
	_ = c.Close()
	return data, nil
}

// probed keeps what the probe read, by game server, for as long as the gate runs: the
// portal shows at once (the probe takes a moment, while the player's game still says
// « searching for the server »), and a fresh reading is taken in the background for the
// next player.
var probed = struct {
	sync.Mutex
	data map[string]probedData
}{data: map[string]probedData{}}

type probedData struct {
	data minecraft.GameData
	at   time.Time
}

// probeCached is probe, from what an earlier entry read when there is one.
func probeCached(upstream string, player *minecraft.Conn) (minecraft.GameData, error) {
	probed.Lock()
	p, ok := probed.data[upstream]
	probed.Unlock()
	if ok {
		// Even an old reading: the switch gives the player the game server's own data
		// anyway (dimension, position, rules, time), so the portal never waits for a probe
		// once the gate has read this server.
		client := player.ClientData()
		go func() {
			if data, err := probe(upstream, client); err == nil {
				remember(upstream, data)
			}
		}()
		return p.data, nil
	}
	data, err := probe(upstream, player.ClientData())
	if err == nil {
		remember(upstream, data)
	}
	return data, err
}

func remember(upstream string, data minecraft.GameData) {
	probed.Lock()
	defer probed.Unlock()
	probed.data[upstream] = probedData{data: data, at: time.Now()}
}

// probeName is the probe's name: short (the game takes up to 16 characters) and new each time.
func probeName() string {
	var b [3]byte
	_, _ = rand.Read(b[:])
	return fmt.Sprintf("DevHub%x", b)
}

// proxyDirect lets an open player straight into the game server, through the gate.
func proxyDirect(log *slog.Logger, l *minecraft.Listener, player *minecraft.Conn, message, upstream, token, portal string) {
	defer player.Close()
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	began := time.Now()
	server, err := dialServer(ctx, upstream, player, true)
	if err != nil {
		log.Warn("serveur de jeu injoignable", "err", err)
		goodbye(player, "Le serveur ne répond pas. / The server isn't answering.")
		return
	}
	defer server.Close()
	spawned := spawnLater(server)
	// The player's game stays on its loading screen until the game server has spawned them,
	// after the chunks around them (StartGameHeld, ReleaseSpawn): opened earlier, it said
	// « Le chunk est toujours en cours de chargement » (Mathéo's capture). The chunks come
	// meanwhile, so the wait is the game server's alone.
	if err := player.StartGameHeld(ctx, server.GameData()); err != nil {
		log.Warn("entrée impossible", "joueur", err)
		return
	}
	log.Info("joueur relayé vers le serveur de jeu", "joueur", player.IdentityData().DisplayName, "durée", time.Since(began).Round(time.Millisecond))
	// The game closes its loading screen before the game server's chunks come through the
	// gate: the world stays covered until they are drawn (Mathéo saw it glitch for a second),
	// as after the portal's switch. The game server holds the player as loading until then.
	_ = server.WritePacket(&packet.ServerBoundLoadingScreen{Type: packet.LoadingScreenTypeStart})
	_ = server.Flush()
	reveal, _ := revealWhenLoaded(player, server, hideWorld(player))
	release := time.AfterFunc(spawnWait, player.ReleaseSpawn)
	defer release.Stop()
	seen := func(pk packet.Packet) bool {
		reveal(pk)
		if spawned(pk) {
			player.ReleaseSpawn()
			log.Info("joueur apparu sur le serveur de jeu", "joueur", player.IdentityData().DisplayName, "durée", time.Since(began).Round(time.Millisecond))
			return true
		}
		return false
	}
	// The player's game knows them by the game server's IDs of this first entry.
	client := server.GameData()
	if backToPortal(log, player, message, relay(log, l, player, server, swap{}, token, linkCode(message), seen, nil)) {
		// « /logout » kept the link valid from now (DevHub's renew_code).
		portalLoop(log, l, player, message, token, portal, time.Now(), client)
	}
}

// turnAwayThenSwitch is a refused player's way in when the gate is the game server's
// proxy: the gate's world (the game server's data), the form, then, once their access is
// open, the game server's world in the same connection.
func turnAwayThenSwitch(log *slog.Logger, l *minecraft.Listener, player *minecraft.Conn, message, token, portal string, issued time.Time, data minecraft.GameData) {
	defer player.Close()
	world := data
	world.WorldName = "DevHub"
	if err := player.StartGameTimeout(world, 15*time.Second); err != nil {
		log.Warn("monde non ouvert", "err", err)
		goodbye(player, textOnly(message))
		return
	}
	portalLoop(log, l, player, message, token, portal, issued, world)
}

// portalLoop is the portal in the same connection: the world hidden, the form, then, once
// the access is open, the game server's world (`client` holds the IDs the player's game
// knows them by). « /logout » brings the player back here, without a transfer either.
// issued is when the message's link was given: a game that comes back within its life sees
// the same QR code, with the time it has left.
func portalLoop(log *slog.Logger, l *minecraft.Listener, player *minecraft.Conn, message, token, portal string, issued time.Time, client minecraft.GameData) {
	if message == "" {
		goodbye(player, "")
		return
	}
	unhide := hideWorld(player)
	defer func() { unhide() }()
	// The link and the QR code renew while the form shows them (`showFormUntil`).
	if issued.IsZero() || time.Since(issued) >= qrEvery || time.Since(issued) < 0 {
		issued = time.Now()
	}
	fresh := &renewal{issued: issued, ask: func() (string, error) {
		m, err := renewMessage(token)
		if err != nil {
			log.Warn("nouveau QR code : DevHub ne répond pas", "err", err)
		}
		return m, err
	}}
	log.Info("joueur sur le portail, formulaire envoyé")
	waiting := false
	for {
		// Opened from the phone while the form is up: in without pressing anything.
		answered, shown := showFormUntil(player, message, formWait, waiting, func() bool {
			_, open, _ := check(token)
			return open
		}, fresh)
		message = shown
		if answered == autoOpened {
			log.Info("accès ouvert pendant le formulaire : entrée automatique")
		} else if answered != opened {
			log.Info("joueur renvoyé au menu", "formulaire", answered)
			goodbye(player, farewell(player, message))
			return
		}
		upstream, open, err := check(token)
		if err != nil {
			log.Warn("DevHub ne répond pas", "err", err)
		}
		if !open {
			// The button turns into a spinner for 3 s, then reads « J'ai ouvert l'accès »
			// again, all in the pack (no form closed and sent again: the world showed).
			log.Info("accès pas encore ouvert : bouton en attente")
			waiting = true
			continue
		}
		waiting = false
		showTransfer(player, message)
		server, err := whileTransferShown(player, message, func() (*minecraft.Conn, error) {
			ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
			defer cancel()
			server, err := dialServer(ctx, upstream, player, false)
			if err == nil {
				if err = server.DoSpawnContext(ctx); err != nil {
					_ = server.Close()
				}
			}
			return server, err
		})
		if err != nil {
			log.Warn("serveur de jeu injoignable", "err", err)
			goodbye(player, "Le serveur ne répond pas. / The server isn't answering.")
			return
		}
		real := server.GameData()
		ids := swap{
			runtime: [2]uint64{real.EntityRuntimeID, client.EntityRuntimeID},
			unique:  [2]int64{real.EntityUniqueID, client.EntityUniqueID},
		}
		log.Info("bascule", "monde porte", fmt.Sprintf("entité %d/%d mode %d/%d perm %d", client.EntityUniqueID, client.EntityRuntimeID, client.PlayerGameMode, client.WorldGameMode, client.PlayerPermissions),
			"monde jeu", fmt.Sprintf("entité %d/%d mode %d/%d perm %d", real.EntityUniqueID, real.EntityRuntimeID, real.PlayerGameMode, real.WorldGameMode, real.PlayerPermissions))
		switchWorld(player, client, real)
		log.Info("joueur passé dans le monde du serveur de jeu, sans transfert", "joueur", player.IdentityData().DisplayName)
		// The game server holds a player as loading until their game says its loading screen
		// is over (the player's own went to the gate): no abilities, no blocks broken.
		_ = server.WritePacket(&packet.ServerBoundLoadingScreen{Type: packet.LoadingScreenTypeStart})
		_ = server.Flush()
		reveal, revealed := revealWhenLoaded(player, server, unhide)
		seen := func(pk packet.Packet) bool { reveal(pk); return false }
		keep := func() {
			if !revealed() {
				reopenTransfer(player, message)
			}
		}
		if !backToPortal(log, player, message, relay(log, l, player, server, ids, token, linkCode(message), seen, keep)) {
			return
		}
		unhide = hideWorld(player)
		// « /logout » or the access's end kept the link valid from now (LOGOUT, renew_code).
		fresh.issued = time.Now()
		log.Info("joueur revenu sur le portail, formulaire envoyé")
	}
}

// silenceWorld stops what the game server's world still plays under the portal: its rain and
// thunder, and every sound and its music (« /logout », Mathéo heard the rain under the QR
// code). The next entry gives its weather back (switchWorld).
func silenceWorld(player *minecraft.Conn) {
	setWeather(player, 0, 0)
	_ = player.WritePacket(&packet.StopSound{StopAll: true, StopMusicLegacy: true})
	_ = player.Flush()
}

// setWeather sets the player's rain and thunder, levels from 0 (none) to 1.
func setWeather(player *minecraft.Conn, rain, lightning float32) {
	event := func(start, stop int32, level float32) packet.Packet {
		if level <= 0 {
			return &packet.LevelEvent{EventType: stop}
		}
		return &packet.LevelEvent{EventType: start, EventData: int32(min(level, 1) * 65535)}
	}
	_ = player.WritePacket(event(packet.LevelEventStartRaining, packet.LevelEventStopRaining, rain))
	_ = player.WritePacket(event(packet.LevelEventStartThunderstorm, packet.LevelEventStopThunderstorm, lightning))
}

// switchWorld moves the player, still in the gate's world, to where the game server put
// them, with its rules: the game server's chunks then arrive through the relay.
func switchWorld(player *minecraft.Conn, gate, real minecraft.GameData) {
	if real.Dimension != gate.Dimension {
		_ = player.WritePacket(&packet.ChangeDimension{Dimension: real.Dimension, Position: real.PlayerPosition})
	}
	_ = player.WritePacket(&packet.SetPlayerGameType{GameType: real.PlayerGameMode})
	_ = player.WritePacket(&packet.SetDifficulty{Difficulty: uint32(real.Difficulty)})
	_ = player.WritePacket(&packet.SetTime{Time: int32(real.Time)})
	setWeather(player, real.RainLevel, real.LightningLevel)
	if len(real.GameRules) > 0 {
		_ = player.WritePacket(&packet.GameRulesChanged{GameRules: real.GameRules})
	}
	_ = player.WritePacket(&packet.MovePlayer{
		EntityRuntimeID: gate.EntityRuntimeID,
		Position:        real.PlayerPosition.Add([3]float32{0, 1.62, 0}),
		Pitch:           real.Pitch,
		Yaw:             real.Yaw,
		HeadYaw:         real.Yaw,
		Mode:            packet.MoveModeTeleport,
		TeleportData:    protocol.Option(protocol.TeleportData{}),
	})
	_ = player.Flush()
}

// revealWhenLoaded closes the gate's screen and shows the world once the game server has
// sent its first chunks and a moment has passed for the game to draw them (8 s at most).
// unhide stops the curtain hideWorld keeps drawn.
func revealWhenLoaded(player, server *minecraft.Conn, unhide func()) (func(pk packet.Packet), func() bool) {
	var once sync.Once
	var done atomic.Bool
	reveal := func() {
		once.Do(func() {
			done.Store(true)
			unhide()
			_ = server.WritePacket(&packet.ServerBoundLoadingScreen{Type: packet.LoadingScreenTypeEnd})
			_ = server.Flush()
			_ = player.WritePacket(&packet.ClientBoundCloseForm{})
			_ = player.WritePacket(&packet.CameraInstruction{Clear: protocol.Option(true)})
			_ = player.WritePacket(&packet.CameraInstruction{Fade: protocol.Option(protocol.CameraInstructionFade{
				TimeData: protocol.Option(protocol.CameraFadeTimeData{FadeOutDuration: 0.5}),
				Colour:   protocol.Option(curtainColour),
			})})
			var all []int32
			for e := int32(packet.HudElementPaperDoll); e <= packet.HudElementItemText; e++ {
				all = append(all, e)
			}
			_ = player.WritePacket(&packet.SetHud{Elements: all, Visibility: packet.HudVisibilityReset})
			_ = player.Flush()
		})
	}
	time.AfterFunc(8*time.Second, reveal)
	var first sync.Once
	return func(pk packet.Packet) {
		switch pk.(type) {
		case *packet.LevelChunk, *packet.SubChunk:
			// The curtain stops being drawn now: it is gone when the world shows (it can't be
			// cut short, and held over the game server's world for seconds).
			first.Do(func() { unhide(); time.AfterFunc(1500*time.Millisecond, reveal) })
		}
	}, done.Load
}

// whileTransferShown runs join (the game server joined) while the transfer screen is up,
// reading the player's packets meanwhile: those of the gate's world are of no use any more,
// and the screen comes back as soon as the player closes it (Échap), so the gate's empty
// world never shows. The reader stops at the player's next packet once join is over (their
// game sends one every tick), before the relay reads them.
func whileTransferShown(player *minecraft.Conn, message string, join func() (*minecraft.Conn, error)) (*minecraft.Conn, error) {
	var stopped atomic.Bool
	reading := make(chan struct{})
	go func() {
		defer close(reading)
		for {
			pk, err := player.ReadPacket()
			if err != nil || stopped.Load() {
				return
			}
			if r, ok := pk.(*packet.ModalFormResponse); ok && r.FormID == transferID {
				reopenTransfer(player, message)
			}
		}
	}()
	server, err := join()
	stopped.Store(true)
	select {
	case <-reading:
	case <-time.After(2 * time.Second):
	}
	return server, err
}

// relay carries the game both ways until either side ends, or the access ends (asked every
// `recheck`: "closed"). `seen` (optional) looks at what the game server sends, and keeps
// from the player what it says is the gate's own. The player's « /logout »
// never reaches the game server: their access closes and they go back to the portal (the
// address they typed, `portal`).
func relay(log *slog.Logger, l *minecraft.Listener, player, server *minecraft.Conn, ids swap, token, code string, seen func(packet.Packet) (swallow bool), transferClosed func()) string {
	done := make(chan string, 3)
	stop := make(chan struct{})
	defer close(stop)
	var shown entities
	tr := newTrace(log, 20*time.Second)
	// The game offers /logout only from the commands list: if the game server sent its own
	// before the relay (or sends none), the player still gets one with /logout.
	var gotCommands atomic.Bool
	fallback := time.AfterFunc(5*time.Second, func() {
		if gotCommands.Load() {
			return
		}
		log.Info("le serveur n'a pas envoyé ses commandes : liste avec /logout seule envoyée")
		c := &packet.AvailableCommands{}
		withLogout(c, french(player))
		_ = player.WritePacket(c)
		_ = player.Flush()
	})
	defer fallback.Stop()
	go func() {
		for {
			pk, err := server.ReadPacket()
			if err != nil {
				var d minecraft.DisconnectError
				if errors.As(err, &d) {
					done <- d.Error()
				} else {
					done <- ""
				}
				return
			}
			if seen != nil && seen(pk) {
				continue // the gate's own (spawnLater), not the player's
			}
			tr.note("serveur", pk)
			if c, ok := pk.(*packet.AvailableCommands); ok {
				gotCommands.Store(true)
				withLogout(c, french(player))
				log.Info("commandes du serveur relayées, /logout ajoutée", "commandes", len(c.Commands))
			}
			ids.apply(pk)
			shown.note(pk)
			if err := player.WritePacket(pk); err != nil {
				done <- ""
				return
			}
		}
	}()
	go func() {
		for {
			pk, err := player.ReadPacket()
			if err != nil {
				done <- ""
				return
			}
			if r, ok := pk.(*packet.ModalFormResponse); ok && (r.FormID == formID || r.FormID == transferID) {
				// The gate's own forms, closed by the switch; the transfer screen closed by
				// the player before the game server's world shows comes back.
				if r.FormID == transferID && transferClosed != nil {
					transferClosed()
				}
				continue
			}
			tr.note("joueur", pk)
			if c, ok := pk.(*packet.CommandRequest); ok && isLogout(c.CommandLine) {
				// With the link's code, which DevHub keeps valid for the portal's QR code.
				if _, _, err := ask("LOGOUT", strings.TrimSpace(token+" "+code)); err != nil {
					log.Warn("DevHub ne répond pas", "err", err)
				}
				done <- "logout"
				return
			}
			ids.apply(pk)
			if err := server.WritePacket(pk); err != nil {
				done <- ""
				return
			}
		}
	}()
	go func() {
		for {
			select {
			case <-stop:
				return
			case <-time.After(recheck):
			}
			if _, open, err := check(token); err == nil && !open {
				done <- "closed"
				return
			}
		}
	}()
	why := <-done
	switch why {
	case "logout", "closed":
		// Back to the portal in the same connection: the game server's things leave the
		// player's game (the next entry sends them again).
		if why == "logout" {
			log.Info("/logout : accès fermé, retour au portail", "joueur", player.IdentityData().DisplayName)
		} else {
			// Closed from DevHub or run out: the link's code is kept valid the same way, for
			// the portal's QR code.
			log.Info("accès fermé ou terminé : retour au portail", "joueur", player.IdentityData().DisplayName)
			if _, _, err := ask("LOGOUT", strings.TrimSpace(token+" "+code)); err != nil {
				log.Warn("DevHub ne répond pas", "err", err)
			}
		}
		_ = server.Close()
		time.Sleep(200 * time.Millisecond) // the game server's last packets, still relayed
		shown.clear(player)
		return why
	case "":
		log.Info("partie terminée", "joueur", player.IdentityData().DisplayName)
	default:
		goodbye(player, strings.TrimPrefix(why, "disconnected: "))
	}
	_ = server.Close()
	return why
}

// backToPortal tells whether the relay's end brings the player back to the portal: after
// « /logout », or when their access is closed (from DevHub, or run out) and the gate has the
// portal to show (DevHub's message with its QR code). Otherwise the game ends.
func backToPortal(log *slog.Logger, player *minecraft.Conn, message, why string) bool {
	switch {
	case why == "logout", why == "closed" && len(qrModules(message)) > 0:
		silenceWorld(player)
		return true
	case why == "closed":
		log.Info("accès terminé : partie coupée", "joueur", player.IdentityData().DisplayName)
		_ = player.Close()
	}
	return false
}

// entities are what the game server showed the player (mobs, items, other players), to
// take away when the player goes back to the portal.
type entities struct {
	mu     sync.Mutex
	actors map[int64]bool
}

func (e *entities) note(pk packet.Packet) {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.actors == nil {
		e.actors = map[int64]bool{}
	}
	switch pk := pk.(type) {
	case *packet.AddActor:
		e.actors[pk.EntityUniqueID] = true
	case *packet.AddItemActor:
		e.actors[pk.EntityUniqueID] = true
	case *packet.AddPainting:
		e.actors[pk.EntityUniqueID] = true
	case *packet.AddPlayer:
		e.actors[pk.AbilityData.EntityUniqueID] = true
	case *packet.RemoveActor:
		delete(e.actors, pk.EntityUniqueID)
	}
}

func (e *entities) clear(player *minecraft.Conn) {
	e.mu.Lock()
	defer e.mu.Unlock()
	for id := range e.actors {
		_ = player.WritePacket(&packet.RemoveActor{EntityUniqueID: id})
	}
	_ = player.Flush()
	e.actors = nil
}

// swap exchanges the player's own entity IDs between the game server's (index 0) and the
// gate's world (1), in every packet field that names an entity, both ways: the player keeps
// the IDs of the gate's world, the game server keeps its own. Empty: nothing to swap.
type swap struct {
	runtime [2]uint64
	unique  [2]int64
}

func (s swap) apply(pk packet.Packet) {
	if s.runtime[0] == s.runtime[1] && s.unique[0] == s.unique[1] {
		return
	}
	s.walk(reflect.ValueOf(pk), "", 0)
}

func (s swap) walk(v reflect.Value, name string, depth int) {
	if depth > 6 {
		return
	}
	switch v.Kind() {
	case reflect.Pointer, reflect.Interface:
		if !v.IsNil() {
			s.walk(v.Elem(), name, depth+1)
		}
	case reflect.Struct:
		t := v.Type()
		for i := 0; i < v.NumField(); i++ {
			if f := t.Field(i); f.IsExported() {
				s.walk(v.Field(i), f.Name, depth+1)
			}
		}
	case reflect.Slice, reflect.Array:
		if v.Type().Elem().Kind() == reflect.Uint8 {
			return // raw bytes (chunks…)
		}
		for i := 0; i < v.Len(); i++ {
			s.walk(v.Index(i), name, depth+1)
		}
	case reflect.Uint64:
		if v.CanSet() && entityField(name) {
			switch v.Uint() {
			case s.runtime[0]:
				v.SetUint(s.runtime[1])
			case s.runtime[1]:
				v.SetUint(s.runtime[0])
			}
		}
	case reflect.Int64:
		if v.CanSet() && entityField(name) {
			switch v.Int() {
			case s.unique[0]:
				v.SetInt(s.unique[1])
			case s.unique[1]:
				v.SetInt(s.unique[0])
			}
		}
	}
}

// entityField says if a field (by its name in gophertunnel) holds an entity's ID.
func entityField(name string) bool {
	if strings.Contains(name, "Block") || strings.Contains(name, "Item") {
		return false
	}
	return strings.Contains(name, "RuntimeID") || strings.Contains(name, "UniqueID") ||
		strings.HasSuffix(name, "EntityID") || strings.HasSuffix(name, "ActorID")
}

// trace notes, for the first moments of a relayed game, which packets go each way (counted
// by type, written once) and the player's abilities and game mode as the game server sends
// them: what the game is told it may do.
type trace struct {
	mu     sync.Mutex
	log    *slog.Logger
	counts map[string]map[string]int
	open   bool
}

func newTrace(log *slog.Logger, d time.Duration) *trace {
	t := &trace{log: log, counts: map[string]map[string]int{}, open: true}
	time.AfterFunc(d, t.write)
	return t
}

func (t *trace) note(from string, pk packet.Packet) {
	t.mu.Lock()
	defer t.mu.Unlock()
	if !t.open {
		return
	}
	if t.counts[from] == nil {
		t.counts[from] = map[string]int{}
	}
	t.counts[from][strings.TrimPrefix(fmt.Sprintf("%T", pk), "*packet.")]++
	switch pk := pk.(type) {
	case *packet.UpdateAbilities:
		t.log.Info("droits du joueur", "de", from, "entité", pk.AbilityData.EntityUniqueID, "permissions", pk.AbilityData.PlayerPermissions, "couches", len(pk.AbilityData.Layers))
	case *packet.SetPlayerGameType:
		t.log.Info("mode de jeu", "de", from, "mode", pk.GameType)
	case *packet.UpdatePlayerGameType:
		t.log.Info("mode de jeu", "de", from, "mode", pk.GameType, "entité", pk.PlayerUniqueID)
	}
}

func (t *trace) write() {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.open = false
	for from, c := range t.counts {
		t.log.Info("paquets après l'entrée", "de", from, "types", fmt.Sprint(c))
	}
}

// isLogout says if a command line is « /logout ».
func isLogout(line string) bool {
	return strings.EqualFold(strings.TrimSpace(line), "/logout")
}

// withLogout adds « /logout » to the game server's commands, for the game to offer it.
func withLogout(c *packet.AvailableCommands, french bool) {
	for _, cmd := range c.Commands {
		if cmd.Name == "logout" {
			return
		}
	}
	c.Commands = append(c.Commands, protocol.Command{
		Name:        "logout",
		Description: logoutDescription(french),
		// Not a cheat (0x80): without it, the game hides the command in a world without cheats.
		Flags:         0x80,
		AliasesOffset: ^uint32(0), // no aliases
		Overloads:     []protocol.CommandOverload{{}},
	})
}

// logoutDescription is /logout's description in the commands list, in the game's language.
func logoutDescription(french bool) string {
	if french {
		return "DevHub : se déconnecter et revenir au portail"
	}
	return "DevHub: sign out and go back to the portal"
}

// linkCode is the code of the message's link (« …/a/<code> »), "" without one.
func linkCode(message string) string {
	for _, f := range strings.Fields(formText(message)) {
		if i := strings.LastIndex(strings.ToLower(f), "/a/"); i >= 0 {
			code := f[i+3:]
			if len(code) > 0 && len(code) <= 12 && strings.IndexFunc(code, func(r rune) bool {
				return !(r >= 'A' && r <= 'Z' || r >= 'a' && r <= 'z' || r >= '0' && r <= '9')
			}) < 0 {
				return code
			}
		}
	}
	return ""
}
