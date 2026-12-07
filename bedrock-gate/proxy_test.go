package main

import (
	"archive/zip"
	"bufio"
	"bytes"
	"context"
	"crypto/aes"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"github.com/google/uuid"
	"github.com/sandertv/gophertunnel/minecraft/resource"
	"io"
	"log/slog"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/go-gl/mathgl/mgl32"
	"github.com/pion/webrtc/v4"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

func TestMain(m *testing.M) {
	// Test clients sign their own login: no Xbox account to check.
	verifyXbox = false
	// One DevHub for every gate the tests start (gates keep running until the end).
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		panic(err)
	}
	go devhub.serve(l)
	control = l.Addr().String()
	recheck = 500 * time.Millisecond
	curtainEvery = 200 * time.Millisecond
	// The fake DevHub gives a new QR code only to the test that asks for it (`renews`).
	qrEvery = time.Second
	os.Exit(m.Run())
}

// gameData is the fake game server's world: the player somewhere else than in the gate's
// default world, with their own entity IDs.
var gameData = minecraft.GameData{
	WorldName:       "Le jeu",
	EntityRuntimeID: 77,
	EntityUniqueID:  77,
	PlayerPosition:  mgl32.Vec3{10, 70, 20},
	PlayerGameMode:  1,
	WorldGameMode:   1,
	Difficulty:      2,
	Time:            6000,
	RainLevel:       1, // it rains: the portal stops it, the game server's world gives it back
}

// joined is who the fake game server saw come in.
type joined struct {
	name, xuid string
	spawned    bool
	selfSigned string // the self-signed ID: an offline server finds the player's data by it
	// released: when the game server spawned the player, after the terrain around them.
	released time.Time
}

// spawnDelay is how long the fake game server takes, after the terrain, to spawn a player.
const spawnDelay = 300 * time.Millisecond

// fakeGame is a game server in offline mode (gophertunnel, NetherNet), as BDS with
// online-mode=false: it takes the name and XUID it is given, and sends, once the player is
// in, a packet naming the player's entity.
func fakeGame(t *testing.T) (addr string, seen <-chan joined) {
	t.Helper()
	handler := endpoint.HandlerConfig{}.New()
	tcp, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	srv := &http.Server{Handler: handler}
	go func() { _ = srv.Serve(tcp) }()
	t.Cleanup(func() { _ = srv.Close() })
	key, _ := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	var se webrtc.SettingEngine
	se.SetIncludeLoopbackCandidate(true)
	se.SetNetworkTypes([]webrtc.NetworkType{webrtc.NetworkTypeUDP4})
	network := minecraft.NetherNet{Signaling: handler, ListenConfig: nethernet.ListenConfig{
		API: webrtc.NewAPI(webrtc.WithSettingEngine(se)),
		IssueServerIdentity: func(context.Context) (*nethernet.Identity, error) {
			return nethernet.ServerIdentity(key, "self")
		},
	}}
	l, err := minecraft.ListenConfig{AuthenticationDisabled: true, DisableReaderLimits: true}.ListenNetwork(network, "")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = l.Close() })
	ch := make(chan joined, 8)
	go func() {
		for {
			c, err := l.Accept()
			if err != nil {
				return
			}
			go func(conn *minecraft.Conn) {
				defer conn.Close()
				id := conn.IdentityData()
				// As BDS: the terrain around the player first, then the spawn.
				fail := func() { ch <- joined{id.DisplayName, id.XUID, false, conn.ClientData().SelfSignedID, time.Time{}} }
				ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
				defer cancel()
				if err := conn.StartGameHeld(ctx, gameData); err != nil {
					fail()
					return
				}
				_ = conn.WritePacket(&packet.LevelChunk{Position: protocol.ChunkPos{0, 0}, SubChunkCount: 0, RawPayload: []byte{0}})
				_ = conn.Flush()
				time.Sleep(spawnDelay)
				released := time.Now()
				conn.ReleaseSpawn()
				select {
				case <-conn.Spawned():
				case <-ctx.Done():
					fail()
					return
				}
				ch <- joined{id.DisplayName, id.XUID, true, conn.ClientData().SelfSignedID, released}
				_ = conn.WritePacket(&packet.AvailableCommands{})
				_ = conn.WritePacket(&packet.SetActorData{EntityRuntimeID: gameData.EntityRuntimeID, Tick: 1})
				_ = conn.WritePacket(&packet.LevelChunk{Position: protocol.ChunkPos{0, 1}, SubChunkCount: 0, RawPayload: []byte{0}})
				_ = conn.WritePacket(&packet.Text{TextType: packet.TextTypeRaw, Message: "bienvenue sur le jeu"})
				_ = conn.Flush()
				for {
					pk, err := conn.ReadPacket()
					if err != nil {
						return
					}
					// The player's own moves name their entity by the game server's ID.
					if m, ok := pk.(*packet.Animate); ok {
						reply := "mauvais identifiant"
						if m.EntityRuntimeID == gameData.EntityRuntimeID {
							reply = "identifiant du jeu"
						}
						_ = conn.WritePacket(&packet.Text{TextType: packet.TextTypeRaw, Message: reply})
						_ = conn.Flush()
					}
				}
			}(c.(*minecraft.Conn))
		}
	}()
	return tcp.Addr().String(), ch
}

// fakeDevHub answers the gate's CHECK with the access it is told.
type fakeDevHub struct {
	mu       sync.Mutex
	open     bool
	upstream string
	logouts  int
	// renews: RENEW answered (a new link each time), counted.
	renews  bool
	renewed int
	// ticket is the current test's player's: a player left from an earlier test (its gate
	// goes on in the background) has another one, so that it neither opens nor counts here.
	ticket string
	tests  int
}

var devhub = &fakeDevHub{}

func (d *fakeDevHub) set(open bool) {
	d.mu.Lock()
	d.open = open
	d.mu.Unlock()
}

// reset gives the access and the game server for the next player.
func (d *fakeDevHub) reset(open bool, upstream string) {
	d.mu.Lock()
	d.open, d.upstream, d.logouts = open, upstream, 0
	d.renews, d.renewed = false, 0
	d.tests++
	d.ticket = fmt.Sprintf("jeton-du-joueur-%d", d.tests)
	d.mu.Unlock()
}

func (d *fakeDevHub) currentTicket() string {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.ticket
}

func (d *fakeDevHub) serve(l net.Listener) {
	func() {
		for {
			c, err := l.Accept()
			if err != nil {
				return
			}
			line, _ := bufio.NewReader(c).ReadString('\n')
			d.mu.Lock()
			word := "CLOSED"
			if d.open {
				word = "OPEN"
			}
			if strings.TrimSpace(line) == "LOGOUT "+d.ticket {
				d.open = false
				d.logouts++
				line = "CHECK " + d.ticket
			}
			if strings.TrimSpace(line) == "RENEW "+d.ticket && d.renews {
				d.renewed++
				m := strings.Replace(linkMessage, "K7F3QZ", fmt.Sprintf("NEW%03d", d.renewed), 1)
				fmt.Fprintf(c, "MESSAGE %s\n", base64.StdEncoding.EncodeToString([]byte(m)))
			} else if strings.TrimSpace(line) == "CHECK "+d.ticket {
				fmt.Fprintf(c, "%s %s\n", word, d.upstream)
			} else {
				fmt.Fprintln(c, "CLOSED")
			}
			d.mu.Unlock()
			_ = c.Close()
		}
	}()
}

// withHeaders adds what DevHub adds to a player's join.
type withHeaders struct{ h map[string]string }

func (w withHeaders) RoundTrip(r *http.Request) (*http.Response, error) {
	r = r.Clone(r.Context())
	for k, v := range w.h {
		r.Header.Set(k, v)
	}
	return http.DefaultTransport.RoundTrip(r)
}

// startGate runs the gate (asking the tests' DevHub), and gives its signaling address.
func startGate(t *testing.T) string {
	t.Helper()
	log := slog.New(slog.NewTextHandler(newTestWriter(t), nil))
	ready := make(chan string, 1)
	go func() {
		_ = run(log, "127.0.0.1:0", "127.0.0.1:0", "127.0.0.1", filepath.Join(t.TempDir(), "k.pem"), ready)
	}()
	select {
	case a := <-ready:
		return a
	case <-time.After(10 * time.Second):
		t.Fatal("gate not listening")
	}
	return ""
}

// deviceID is the test player's game's own self-signed ID.
const deviceID = "6f1b3a52-9c1e-4d2a-8b7e-3f0c5d9a1e24"

// player joins the gate as the game does, with their name and XUID.
func player(t *testing.T, gate string) *minecraft.Conn {
	t.Helper()
	return playerWith(t, gate, qrMessage)
}

// playerWith is player refused with message.
func playerWith(t *testing.T, gate, message string) *minecraft.Conn {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	ck, _ := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	id, err := nethernet.SelfSignedIdentity(ck, "Steve")
	if err != nil {
		t.Fatal(err)
	}
	signaling := endpoint.ClientConfig{HTTPClient: &http.Client{Transport: withHeaders{map[string]string{
		"X-DevHub-Check":   devhub.currentTicket(),
		"X-DevHub-Message": base64.StdEncoding.EncodeToString([]byte(message)),
	}}}}.New()
	network := minecraft.NetherNet{Signaling: signaling, Dialer: nethernet.Dialer{Identity: id}}
	conn, err := minecraft.Dialer{
		IdentityData:        login.IdentityData{DisplayName: "Steve", XUID: "2535400000000001"},
		ClientData:          login.ClientData{SelfSignedID: deviceID},
		KeepXBLIdentityData: true,
	}.DialContextNetwork(ctx, network, "http://"+gate)
	if err != nil {
		t.Fatalf("the player doesn't reach the gate: %v", err)
	}
	t.Cleanup(func() { _ = conn.Close() })
	if err := conn.DoSpawnContext(ctx); err != nil {
		t.Fatalf("spawn: %v", err)
	}
	return conn
}

// readUntil reads what reaches the player until one packet passes test.
func readUntil(t *testing.T, conn *minecraft.Conn, what string, test func(packet.Packet) bool) {
	t.Helper()
	_ = conn.SetReadDeadline(time.Now().Add(30 * time.Second))
	for {
		pk, err := conn.ReadPacket()
		if err != nil {
			t.Fatalf("waiting for %s: %v", what, err)
		}
		if test(pk) {
			return
		}
	}
}

func text(want string) func(packet.Packet) bool {
	return func(pk packet.Packet) bool {
		m, ok := pk.(*packet.Text)
		return ok && m.Message == want
	}
}

// An open player goes straight into the game server through the gate, as themselves.
func TestAnOpenPlayerPlaysThroughTheGate(t *testing.T) {
	game, seen := fakeGame(t)
	d := devhub
	d.reset(true, game)
	gate := startGate(t)
	conn := player(t, gate)
	in := time.Now()
	// The gate's pack comes for the portal that « /logout » brings back, and it leaves the
	// game server alone: no font, its forms untouched (only the gate's are restyled).
	for _, p := range conn.ResourcePacks() {
		for name := range packContents(t, p) {
			if strings.HasPrefix(name, "font/") {
				t.Fatalf("an open player's pack changes the game's font (%s)", name)
			}
		}
	}
	if got := conn.GameData().WorldName; got != gameData.WorldName {
		t.Fatalf("the player is in %q, not in the game server's world", got)
	}
	select {
	case j := <-seen:
		if j.name != "Steve" || j.xuid != "2535400000000001" {
			t.Fatalf("the game server saw %q (XUID %q), not the player", j.name, j.xuid)
		}
		// The player's game leaves its loading screen once the game server spawned them, after
		// the terrain: earlier, it said « Le chunk est toujours en cours de chargement ».
		if !j.spawned || in.Before(j.released) {
			t.Fatal("the player's game opened the world before the game server spawned them")
		}
	case <-time.After(10 * time.Second):
		t.Fatal("the game server saw nobody")
	}
	readUntil(t, conn, "the game server's message", text("bienvenue sur le jeu"))
	// A real game in a big world asks for more than gophertunnel's 1024 sub-chunks at once:
	// the gate dropped the player for it.
	_ = conn.WritePacket(&packet.SubChunkRequest{Offsets: make([]protocol.SubChunkOffset, 1157)})
	_ = conn.WritePacket(&packet.Animate{EntityRuntimeID: conn.GameData().EntityRuntimeID})
	readUntil(t, conn, "the game server's answer", text("identifiant du jeu"))
}

// A refused player waits in the gate's world (built from the game server's), and once their
// access is open, switches to the game server's world in the same connection: no transfer.
func TestARefusedPlayerSwitchesWorldWithoutATransfer(t *testing.T) {
	game, seen := fakeGame(t)
	d := devhub
	d.reset(false, game)
	gate := startGate(t)
	conn := player(t, gate)
	// The gate read the game server's world (a login that doesn't spawn) under a name of its
	// own: the game server could still hold that login when the player's real one comes.
	select {
	case j := <-seen:
		if !strings.HasPrefix(j.name, "DevHub") || j.xuid != "" {
			t.Fatalf("the probe logged in as %q (XUID %q)", j.name, j.xuid)
		}
		// It doesn't wait for the game server to spawn it (seconds of chunks).
		if j.spawned {
			t.Fatal("the probe waited to be spawned")
		}
		// With the player's self-signed ID, an offline server takes the probe for the player:
		// it loads their data, then saves it as an empty player's when the probe leaves.
		if j.selfSigned == deviceID || j.selfSigned == playerID(login.IdentityData{XUID: "2535400000000001"}) {
			t.Fatal("the probe logs in as the player (their self-signed ID)")
		}
	case <-time.After(10 * time.Second):
		t.Fatal("the gate didn't read the game server's world")
	}
	if got := conn.GameData().WorldName; got != "DevHub" {
		t.Fatalf("the player is in %q, not in the gate's world", got)
	}
	if got := conn.GameData().PlayerPosition; got != gameData.PlayerPosition {
		t.Fatalf("the gate's world puts the player at %v, not where the game server does", got)
	}
	packs := conn.ResourcePacks()
	if len(packs) != 1 {
		t.Fatalf("the gate's pack didn't reach the player: %v", packs)
	}
	gateID := conn.GameData().EntityRuntimeID
	var formID uint32
	readUntil(t, conn, "the form", func(pk packet.Packet) bool {
		f, ok := pk.(*packet.ModalFormRequest)
		if ok {
			formID = f.FormID
		}
		return ok
	})
	// "J'ai ouvert l'accès" before opening it: the form again, its button a spinner.
	_ = conn.WritePacket(&packet.ModalFormResponse{FormID: formID, ResponseData: protocol.Option([]byte("0"))})
	readUntil(t, conn, "the form with the spinner", func(pk packet.Packet) bool {
		f, ok := pk.(*packet.ModalFormRequest)
		return ok && strings.Contains(string(f.FormData), "textures/devhub/t/button_wait")
	})
	d.set(true)
	_ = conn.WritePacket(&packet.ModalFormResponse{FormID: formID, ResponseData: protocol.Option([]byte("0"))})
	moved, actor, transfers := false, false, 0
	readUntil(t, conn, "the game server's world", func(pk packet.Packet) bool {
		switch pk := pk.(type) {
		case *packet.Transfer:
			t.Fatal("the player is transferred: the game would show its loading screen")
		case *packet.ModalFormRequest:
			if pk.FormID == transferID {
				transfers++
				if transfers == 1 {
					// Échap on the transfer screen: it comes back, the gate's world never shows.
					_ = conn.WritePacket(&packet.ModalFormResponse{FormID: transferID, CancelReason: protocol.Option[uint8](packet.ModalFormCancelReasonUserClosed)})
				}
			}
		case *packet.MovePlayer:
			moved = moved || pk.EntityRuntimeID == gateID && pk.Position.Sub(gameData.PlayerPosition).Len() < 2
		case *packet.SetActorData:
			// The game server names the player by its own ID: the gate gives the player theirs.
			if pk.EntityRuntimeID != gateID {
				t.Fatalf("the player's entity comes as %d, not as their own %d", pk.EntityRuntimeID, gateID)
			}
			actor = true
		}
		return actor && transfers >= 2
	})
	if !moved {
		t.Fatal("the player wasn't moved to where the game server put them")
	}
	select {
	case j := <-seen:
		if j.name != "Steve" || j.xuid != "2535400000000001" || !j.spawned {
			t.Fatalf("the game server got %+v", j)
		}
		// The account's own ID, the same on every device and at every entry.
		if want := playerID(login.IdentityData{XUID: "2535400000000001"}); want == "" || j.selfSigned != want {
			t.Fatalf("the game server saw the self-signed ID %q, not the account's %q", j.selfSigned, want)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("the game server saw nobody")
	}
	readUntil(t, conn, "the game server's message", text("bienvenue sur le jeu"))
	// A game sends its input every tick: the gate's reader of the transfer screen stops at
	// the first one.
	_ = conn.WritePacket(&packet.PlayerAuthInput{Tick: 1})
	_ = conn.WritePacket(&packet.Animate{EntityRuntimeID: gateID})
	readUntil(t, conn, "the game server's answer", text("identifiant du jeu"))
}

// Access opened elsewhere (the phone) while the form is up: the gate closes the form and
// the player goes in without pressing anything.
func TestAccessOpenedWhileTheFormIsUpLetsThePlayerIn(t *testing.T) {
	game, seen := fakeGame(t)
	d := devhub
	d.reset(false, game)
	gate := startGate(t)
	conn := player(t, gate)
	<-seen // the probe
	gateID := conn.GameData().EntityRuntimeID
	var formID uint32
	readUntil(t, conn, "the form", func(pk packet.Packet) bool {
		f, ok := pk.(*packet.ModalFormRequest)
		if ok {
			formID = f.FormID
		}
		return ok
	})
	d.set(true)
	closed := false
	readUntil(t, conn, "the game server's world", func(pk packet.Packet) bool {
		switch pk := pk.(type) {
		case *packet.ClientBoundCloseForm:
			if !closed {
				closed = true
				// As the game does: the closed form gets its answer.
				_ = conn.WritePacket(&packet.ModalFormResponse{FormID: formID, CancelReason: protocol.Option[uint8](packet.ModalFormCancelReasonUserClosed)})
			}
		case *packet.Transfer:
			t.Fatal("the player is transferred: the game would show its loading screen")
		case *packet.SetActorData:
			return pk.EntityRuntimeID == gateID
		}
		return false
	})
	if !closed {
		t.Fatal("the gate didn't close the form")
	}
	select {
	case j := <-seen:
		if j.name != "Steve" || !j.spawned {
			t.Fatalf("the game server got %+v", j)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("the game server saw nobody")
	}
	readUntil(t, conn, "the game server's message", text("bienvenue sur le jeu"))
}

// When the access ends, a proxied game ends too.
func TestAccessClosedFromDevHubGoesBackToThePortal(t *testing.T) {
	game, _ := fakeGame(t)
	d := devhub
	d.reset(true, game)
	gate := startGate(t)
	conn := player(t, gate)
	// Gone at the end: its gate would otherwise go on asking the shared fake DevHub.
	defer conn.Close()
	readUntil(t, conn, "the game server's message", text("bienvenue sur le jeu"))
	// « Fermer l'accès » on DevHub's page, or the access runs out: the portal, in the same
	// connection, as with /logout.
	d.set(false)
	readUntil(t, conn, "the portal's form", func(pk packet.Packet) bool {
		if _, ok := pk.(*packet.Transfer); ok {
			t.Fatal("the player is transferred to the portal")
		}
		_, ok := pk.(*packet.ModalFormRequest)
		return ok
	})
	d.mu.Lock()
	logouts := d.logouts
	d.mu.Unlock()
	if logouts != 1 {
		t.Fatalf("the link's code wasn't kept for the portal (%d logouts)", logouts)
	}
	// Opened again: back in the game.
	d.set(true)
	readUntil(t, conn, "the game server's message", text("bienvenue sur le jeu"))
}

// The pack stays loaded when the player goes on to the game server: it leaves that server's
// forms and the game's font alone, only the gate's own forms (titled with the pack's keys)
// take DevHub's look.
func TestTheProxiedPackLeavesTheGameServersFormsAlone(t *testing.T) {
	p, err := gatePack(true)
	if err != nil {
		t.Fatal(err)
	}
	files := packContents(t, p)
	if _, ok := files["font/default8.png"]; ok {
		t.Fatal("the game's font would change for the whole game")
	}
	ui := string(files["ui/server_form.json"])
	for _, want := range []string{"devhub_or_long_form", "game@server_form.long_form", "(#title_text = 'devhub.title')", "(#title_text = 'devhub.transfer.title')", `"custom_form":"@server_form.custom_form"`} {
		if !strings.Contains(ui, want) {
			t.Fatalf("server_form.json lacks %q", want)
		}
	}
}

// packContents is every file of a pack, by name.
func packContents(t *testing.T, p *resource.Pack) map[string][]byte {
	t.Helper()
	data := make([]byte, p.Len())
	if _, err := p.ReadAt(data, 0); err != nil && err != io.EOF {
		t.Fatal(err)
	}
	z, err := zip.NewReader(bytes.NewReader(data), int64(len(data)))
	if err != nil {
		t.Fatal(err)
	}
	files := map[string][]byte{}
	for _, f := range z.File {
		r, err := f.Open()
		if err != nil {
			t.Fatal(err)
		}
		files[f.Name], _ = io.ReadAll(r)
		_ = r.Close()
	}
	return decryptPack(t, p.ContentKey(), files)
}

// decryptPack reads an encrypted pack as the game does: contents.json, after its 256-byte
// header, decrypted with the pack's key, then each file with its own key.
func decryptPack(t *testing.T, key string, files map[string][]byte) map[string][]byte {
	t.Helper()
	contents, ok := files["contents.json"]
	if !ok || len(key) != 32 || len(contents) < 256 {
		t.Fatalf("not an encrypted pack (key %q)", key)
	}
	var list struct {
		Content []struct{ Path, Key string }
	}
	if err := json.Unmarshal(uncfb8(key, contents[256:]), &list); err != nil {
		t.Fatalf("contents.json: %v", err)
	}
	out := map[string][]byte{"manifest.json": files["manifest.json"]}
	for _, e := range list.Content {
		data, ok := files[e.Path]
		if !ok {
			t.Fatalf("%s listed but not in the pack", e.Path)
		}
		out[e.Path] = uncfb8(e.Key, data)
	}
	if len(out) != len(files)-1 {
		t.Fatalf("%d files, %d listed", len(files), len(out))
	}
	return out
}

// uncfb8 decrypts AES-256-CFB8, the IV being the key's first 16 bytes.
func uncfb8(key string, data []byte) []byte {
	block, err := aes.NewCipher([]byte(key))
	if err != nil {
		panic(err)
	}
	reg := []byte(key[:16])
	out := make([]byte, len(data))
	stream := make([]byte, aes.BlockSize)
	for i, c := range data {
		block.Encrypt(stream, reg)
		out[i] = c ^ stream[0]
		copy(reg, reg[1:])
		reg[len(reg)-1] = c
	}
	return out
}

// packZip is the pack's files, decrypted, as a zip to open by name.
func packZip(t *testing.T, p *resource.Pack) *zip.Reader {
	t.Helper()
	files := packContents(t, p)
	var buf bytes.Buffer
	w := zip.NewWriter(&buf)
	for name, data := range files {
		f, _ := w.Create(name)
		_, _ = f.Write(data)
	}
	_ = w.Close()
	z, err := zip.NewReader(bytes.NewReader(buf.Bytes()), int64(buf.Len()))
	if err != nil {
		t.Fatal(err)
	}
	return z
}

// « /logout » in game closes the player's access and sends them back to the portal; the
// game offers the command, and the game server never sees it.
func TestLogoutClosesTheAccessAndGoesBackToThePortal(t *testing.T) {
	game, _ := fakeGame(t)
	d := devhub
	d.reset(true, game)
	gate := startGate(t)
	conn := player(t, gate)
	readUntil(t, conn, "the commands with /logout", func(pk packet.Packet) bool {
		c, ok := pk.(*packet.AvailableCommands)
		if !ok {
			return false
		}
		for _, cmd := range c.Commands {
			if cmd.Name == "logout" {
				return true
			}
		}
		t.Fatal("the game isn't offered /logout")
		return false
	})
	_ = conn.WritePacket(&packet.CommandRequest{CommandLine: "/logout", CommandOrigin: protocol.CommandOrigin{Origin: protocol.CommandOriginPlayer}})
	// The portal, in the same connection: no transfer (the game's loading screens), and
	// nothing of the game server's world heard under it (its rain, its sounds).
	stopped, dry := false, false
	readUntil(t, conn, "the portal's form", func(pk packet.Packet) bool {
		switch pk := pk.(type) {
		case *packet.Transfer:
			t.Fatal("the player is transferred to the portal")
		case *packet.StopSound:
			stopped = stopped || pk.StopAll
		case *packet.LevelEvent:
			dry = dry || pk.EventType == packet.LevelEventStopRaining
		case *packet.ModalFormRequest:
			return true
		}
		return false
	})
	if !stopped || !dry {
		t.Fatalf("under the portal, the game server's world still plays (sounds stopped %v, rain stopped %v)", stopped, dry)
	}
	d.mu.Lock()
	logouts, open := d.logouts, d.open
	d.mu.Unlock()
	if logouts != 1 || open {
		t.Fatalf("the access wasn't closed (%d logouts, open %v)", logouts, open)
	}
	// Opened again: back in the game, still in the same connection, with its rain.
	d.set(true)
	rain := false
	readUntil(t, conn, "the game server's message", func(pk packet.Packet) bool {
		if e, ok := pk.(*packet.LevelEvent); ok && e.EventType == packet.LevelEventStartRaining && e.EventData > 0 {
			rain = true
		}
		return text("bienvenue sur le jeu")(pk)
	})
	if !rain {
		t.Fatal("back in the game, its rain didn't come back")
	}
}

// An offline game server keeps a player's data under the key of their login: the gate signs
// each Xbox account's logins with the same key, every time, and a different one per account.
func TestAPlayerAlwaysLogsInWithTheSameKey(t *testing.T) {
	saved := gateKey
	defer func() { gateKey = saved }()
	k, err := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	gateKey = k
	a1 := playerKey(login.IdentityData{XUID: "2535400000000001"})
	a2 := playerKey(login.IdentityData{XUID: "2535400000000001"})
	b := playerKey(login.IdentityData{XUID: "2535400000000002"})
	if a1 == nil || !a1.PublicKey.Equal(&a2.PublicKey) {
		t.Fatal("the same account gets another key")
	}
	if a1.PublicKey.Equal(&b.PublicKey) {
		t.Fatal("two accounts share a key")
	}
	if !a1.Curve.IsOnCurve(a1.X, a1.Y) {
		t.Fatal("not a valid key")
	}
	if id := playerID(login.IdentityData{XUID: "2535400000000001"}); id == "" || id != playerID(login.IdentityData{XUID: "2535400000000001"}) || id == playerID(login.IdentityData{XUID: "2535400000000002"}) {
		t.Fatal("the self-signed ID isn't the account's own")
	}
	if _, err := uuid.Parse(playerID(login.IdentityData{XUID: "2535400000000001"})); err != nil {
		t.Fatal(err)
	}
	sig, err := ecdsa.SignASN1(rand.Reader, a1, make([]byte, 48))
	if err != nil || !ecdsa.VerifyASN1(&a1.PublicKey, make([]byte, 48), sig) {
		t.Fatal("the key doesn't sign", err)
	}
}

// The game closes a form as soon as a button is pressed, before the gate can send the next
// one: in between, the screen stays the gate's background, never the world. The game holds
// a fade 10 s at most, so the gate draws it again while the player is on the portal, and
// stops once the game server's world is shown.
func TestTheWorldStaysCoveredBetweenForms(t *testing.T) {
	game, _ := fakeGame(t)
	d := devhub
	d.reset(false, game)
	gate := startGate(t)
	conn := player(t, gate)
	curtains := 0
	isCurtain := func(pk packet.Packet) bool {
		c, ok := pk.(*packet.CameraInstruction)
		if !ok {
			return false
		}
		f, ok := c.Fade.Value()
		if !ok {
			return false
		}
		td, _ := f.TimeData.Value()
		if td.FadeOutDuration > 0 {
			return false // the reveal
		}
		// A fade can't be cut short: a long one stays over the game server's world.
		if td.WaitDuration > 1.5 || td.FadeInDuration != 0 {
			t.Fatalf("the curtain would stay over the game server's world, or fades in: %+v", td)
		}
		if col, _ := f.Colour.Value(); col.R != curtainColour.R || col.G != curtainColour.G || col.B != curtainColour.B { // sent without alpha
			t.Fatalf("the curtain is %v, not the gate's background %v", col, curtainColour)
		}
		return true
	}
	var formID uint32
	readUntil(t, conn, "the form", func(pk packet.Packet) bool {
		if isCurtain(pk) {
			curtains++
		}
		f, ok := pk.(*packet.ModalFormRequest)
		if ok {
			formID = f.FormID
		}
		return ok
	})
	start := time.Now()
	readUntil(t, conn, "the curtain drawn again", func(pk packet.Packet) bool {
		if isCurtain(pk) {
			curtains++
		}
		return curtains >= 4
	})
	if time.Since(start) > 3*time.Second {
		t.Fatal("the curtain isn't drawn again while the form is up")
	}
	d.set(true)
	_ = conn.WritePacket(&packet.ModalFormResponse{FormID: formID, ResponseData: protocol.Option([]byte("0"))})
	readUntil(t, conn, "the world shown", func(pk packet.Packet) bool {
		c, ok := pk.(*packet.CameraInstruction)
		if !ok {
			return false
		}
		clear, ok := c.Clear.Value()
		return ok && clear
	})
	_ = conn.WritePacket(&packet.PlayerAuthInput{Tick: 1})
	deadline := time.Now().Add(time.Second)
	_ = conn.SetReadDeadline(deadline)
	for time.Now().Before(deadline) {
		pk, err := conn.ReadPacket()
		if err != nil {
			break
		}
		if c, ok := pk.(*packet.CameraInstruction); ok {
			if f, ok := c.Fade.Value(); ok {
				if td, _ := f.TimeData.Value(); td.FadeOutDuration == 0 {
					t.Fatal("the curtain is drawn again over the game server's world")
				}
			}
		}
		if h, ok := pk.(*packet.SetHud); ok && h.Visibility == packet.HudVisibilityHide {
			t.Fatal("the HUD is hidden again in the game server's world")
		}
	}
}

// The QR code and the link renew while the form shows them: the form is closed and shown
// again with the new ones, and with the countdown under the QR code.
func TestTheQRCodeRenewsWhileTheFormIsUp(t *testing.T) {
	game, seen := fakeGame(t)
	d := devhub
	d.reset(false, game)
	d.mu.Lock()
	d.renews = true
	d.mu.Unlock()
	gate := startGate(t)
	conn := player(t, gate)
	<-seen // the probe
	var first *packet.ModalFormRequest
	readUntil(t, conn, "the form", func(pk packet.Packet) bool {
		first, _ = pk.(*packet.ModalFormRequest)
		return first != nil
	})
	if strings.Contains(string(first.FormData), "devhub:timer") {
		t.Fatal("a picture of the countdown: the pack draws it")
	}
	start := time.Now()
	closed := false
	var next *packet.ModalFormRequest
	readUntil(t, conn, "the form with a new QR code", func(pk packet.Packet) bool {
		switch pk := pk.(type) {
		case *packet.ClientBoundCloseForm:
			closed = true
			_ = conn.WritePacket(&packet.ModalFormResponse{FormID: first.FormID, CancelReason: protocol.Option[uint8](packet.ModalFormCancelReasonUserClosed)})
		case *packet.ModalFormRequest:
			if strings.Contains(string(pk.FormData), "NEW001") {
				next = pk
				return true
			}
		}
		return false
	})
	if !closed {
		t.Fatal("the new form came without closing the one up: the game wouldn't show it")
	}
	if e := time.Since(start); e > 3*qrEvery {
		t.Fatalf("renewed after %v", e)
	}
	for _, want := range []string{"https://dev.example.com/a/NEW001/b/qr.png", "https://dev.example.com/a/NEW001/b/link.png", "button_open"} {
		if !strings.Contains(string(next.FormData), want) {
			t.Fatalf("the new form has no %s: %s", want, next.FormData)
		}
	}
	// « J'ai ouvert l'accès » too early: the form again, with the spinner and the same QR
	// code while it lasts.
	_ = conn.WritePacket(&packet.ModalFormResponse{FormID: first.FormID, ResponseData: protocol.Option([]byte("0"))})
	readUntil(t, conn, "the form again", func(pk packet.Packet) bool {
		f, ok := pk.(*packet.ModalFormRequest)
		if ok && strings.Contains(string(f.FormData), "button_wait") {
			if !strings.Contains(string(f.FormData), "NEW001") {
				t.Fatalf("a new QR code after the button: %s", f.FormData)
			}
			return true
		}
		return false
	})
	// The gate's answer to its own close is no player's answer: the form stays, renewed
	// again, without the spinner (no answer to the button).
	readUntil(t, conn, "the next QR code", func(pk packet.Packet) bool {
		switch pk := pk.(type) {
		case *packet.ClientBoundCloseForm:
			_ = conn.WritePacket(&packet.ModalFormResponse{FormID: first.FormID, CancelReason: protocol.Option[uint8](packet.ModalFormCancelReasonUserClosed)})
		case *packet.Disconnect:
			t.Fatal("the player was sent away")
		case *packet.ModalFormRequest:
			if strings.Contains(string(pk.FormData), "NEW002") {
				if strings.Contains(string(pk.FormData), "button_wait") {
					t.Fatal("the renewed form shows the spinner")
				}
				return true
			}
		}
		return false
	})
}

// Échap on the form shows it again: only « Fermer » sends the player away.
func TestEscapeShowsTheFormAgain(t *testing.T) {
	game, seen := fakeGame(t)
	d := devhub
	d.reset(false, game)
	gate := startGate(t)
	// A QR code the pack draws, as on a domain: the card's animations are the pack's.
	blank := make([][]bool, 21)
	for y := range blank {
		blank[y] = make([]bool, 21)
	}
	conn := playerWith(t, gate, glyphMessage("dev.example.com/a/K7F3QZ", blank))
	<-seen // the probe
	var first *packet.ModalFormRequest
	readUntil(t, conn, "the form", func(pk packet.Packet) bool {
		first, _ = pk.(*packet.ModalFormRequest)
		return first != nil
	})
	if strings.Contains(string(first.FormData), "scanne") || strings.Contains(string(first.FormData), waitMark) {
		t.Fatal("the first form isn't drawn by the pack, or is shown still: no opening animation")
	}
	_ = conn.WritePacket(&packet.ModalFormResponse{FormID: first.FormID, CancelReason: protocol.Option[uint8](packet.ModalFormCancelReasonUserClosed)})
	var again *packet.ModalFormRequest
	readUntil(t, conn, "the form again", func(pk packet.Packet) bool {
		switch f := pk.(type) {
		case *packet.Disconnect:
			t.Fatal("Échap sent the player away")
		case *packet.ModalFormRequest:
			again = f
			return true
		}
		return false
	})
	// Shown again without the card's opening animations (Mathéo's ask), as after the orange
	// button.
	if !strings.Contains(string(again.FormData), waitMark) {
		t.Fatal("the form comes back animated after Échap")
	}
	// The game, still closing the last form, refuses this one (busy): it comes again at once,
	// not at the next resend, seconds later (Mathéo saw the wait).
	_ = conn.WritePacket(&packet.ModalFormResponse{FormID: first.FormID, CancelReason: protocol.Option[uint8](packet.ModalFormCancelReasonUserBusy)})
	refused := time.Now()
	readUntil(t, conn, "the form after the game was busy", func(pk packet.Packet) bool {
		_, ok := pk.(*packet.ModalFormRequest)
		return ok
	})
	if d := time.Since(refused); d > time.Second {
		t.Fatalf("the form came back %v after the game was busy", d)
	}
	// « Fermer »: away.
	_ = conn.WritePacket(&packet.ModalFormResponse{FormID: first.FormID, ResponseData: protocol.Option([]byte("1"))})
	_ = conn.SetReadDeadline(time.Now().Add(10 * time.Second))
	for {
		if _, err := conn.ReadPacket(); err != nil {
			if !strings.Contains(err.Error(), "See you soon") && !strings.Contains(err.Error(), "À bientôt") {
				t.Fatalf("not the farewell: %v", err)
			}
			return
		}
	}
}
