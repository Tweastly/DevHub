// Command devhub-bedrock-gate is DevHub's door for Minecraft Bedrock players whose address
// isn't open on a private port (`portguard`): a fake server that lets them connect, then
// sends them away with DevHub's message (the link to open their access) on the game's own
// disconnect screen.
//
// Bedrock 1.26.60+ joins by NetherNet: HTTP signaling on the game's TCP port
// (POST /v1/join/<network ID>), then WebRTC data channels on UDP. DevHub listens on the
// private TCP port itself, and relays a refused player's signaling here (-signal, on
// loopback only), adding the message to show in the X-DevHub-Message header. The WebRTC
// traffic comes straight to this program's own UDP port (-udp), announced with the
// server's public address (-public-ip).
//
// The game protocol is gophertunnel's: the login (nothing about the player's account is
// checked or kept), the font pack (`fontPack`: square glyphs DevHub draws a QR code with,
// since the game's own blocks are shorter than a line), the message in a form, then back to the
// menu (or the message on the disconnection screen if the world can't be opened).
package main

import (
	"archive/zip"
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"crypto/x509"
	"embed"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"errors"
	"flag"
	"fmt"
	"image/color"
	"io/fs"
	"log/slog"
	"net"
	"net/http"
	"os"
	"sort"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/go-gl/mathgl/mgl32"
	"github.com/pion/ice/v4"
	"github.com/pion/logging"
	"github.com/pion/webrtc/v4"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
	"github.com/sandertv/gophertunnel/minecraft/resource"
)

const (
	defaultMessage = "Serveur privé\nConnecte-toi à DevHub pour entrer." // plain: the screen shows § codes as they are
	messageTTL     = 2 * time.Minute
	maxMessage     = 8192
)

func main() {
	signal := flag.String("signal", "127.0.0.1:19131", "TCP address of the HTTP signaling, relayed by DevHub (loopback)")
	udp := flag.String("udp", "0.0.0.0:19140", "UDP address of every WebRTC connection")
	publicIP := flag.String("public-ip", "", "public IPv4 of the server, announced to the players")
	keyFile := flag.String("key", "bedrock-gate.pem", "key of the server's identity, kept so players trust it once")
	flag.StringVar(&control, "devhub", "", "DevHub's loopback address the gate asks about a player's access (proxy for offline game servers)")
	qrSize := flag.Int("qr", 0, "width of DevHub's QR codes, quiet zone included: the pack draws that size only")
	front := flag.Bool("front", false, "run in the game's project, in front of its server (front.go): settings from DevHub's variables")
	upstream := flag.String("upstream", "", "front mode: the game server, host:port on the project's network")
	listen := flag.Int("listen", 19132, "front mode: the public port, TCP (signaling) and UDP (WebRTC, server list)")
	flag.Parse()
	log := slog.New(slog.NewTextHandler(os.Stderr, &slog.HandlerOptions{Level: slog.LevelInfo}))
	slog.SetDefault(log)
	if *front {
		frontSecret = os.Getenv("DEVHUB_GATE_SECRET")
		frontUpstream = *upstream
		control = os.Getenv("DEVHUB_CONTROL")
		*publicIP = os.Getenv("DEVHUB_PUBLIC_IP")
		*qrSize, _ = strconv.Atoi(os.Getenv("DEVHUB_GATE_QR"))
		*signal = fmt.Sprintf(":%d", *listen)
		*udp = fmt.Sprintf("0.0.0.0:%d", *listen)
		// DevHub's own gate key: the same identity, and the same player IDs (saved data),
		// whichever container the gate runs in.
		*keyFile = "/tmp/bedrock-gate.pem"
		if err := os.WriteFile(*keyFile, []byte(os.Getenv("DEVHUB_GATE_KEY")), 0o600); err != nil || frontSecret == "" || frontUpstream == "" || os.Getenv("DEVHUB_GATE_KEY") == "" {
			fmt.Fprintln(os.Stderr, "-front: DEVHUB_GATE_SECRET, DEVHUB_GATE_KEY and -upstream are needed")
			os.Exit(2)
		}
		log.Info("porte dans le projet du jeu", "port", *listen, "serveur", frontUpstream)
	}
	onlySize(*qrSize)
	if net.ParseIP(*publicIP).To4() == nil {
		fmt.Fprintln(os.Stderr, "-public-ip: the server's public IPv4 is needed")
		os.Exit(2)
	}
	if err := run(log, *signal, *udp, *publicIP, *keyFile, nil); err != nil {
		log.Error("devhub-bedrock-gate", "err", err)
		os.Exit(1)
	}
}

// messages keeps what to show each joining player, by the network ID of their signaling.
type messages struct {
	mu sync.Mutex
	m  map[string]entry
}

type entry struct {
	text   string
	server string // host:port the player typed (the join's Host), where "J'ai ouvert l'accès" sends them
	token  string // what DevHub knows the player by (X-DevHub-Check), to ask about their access
	at     time.Time
	// issued is when the message's link was given (now - X-DevHub-Age): a game that comes back
	// gets the same QR code, and its countdown the time it has left.
	issued time.Time
}

func (s *messages) put(id, text, server, token string, age time.Duration) {
	s.mu.Lock()
	defer s.mu.Unlock()
	now := time.Now()
	for k, e := range s.m {
		if now.Sub(e.at) > messageTTL {
			delete(s.m, k)
		}
	}
	if len(s.m) < 10000 {
		s.m[id] = entry{text, server, token, now, now.Add(-age)}
	}
}

func (s *messages) peekEntry(id string) entry {
	s.mu.Lock()
	defer s.mu.Unlock()
	e, ok := s.m[id]
	if !ok || time.Since(e.at) > messageTTL {
		return entry{text: unknownMessage}
	}
	return e
}

func (s *messages) take(id string) entry {
	s.mu.Lock()
	defer s.mu.Unlock()
	e, ok := s.m[id]
	delete(s.m, id)
	if !ok || time.Since(e.at) > messageTTL {
		return entry{text: unknownMessage}
	}
	return e
}

// linkAge reads X-DevHub-Age (seconds since DevHub gave the message's link), within a QR
// code's life: 0 when missing or wrong.
func linkAge(raw string) time.Duration {
	n, err := strconv.ParseUint(strings.TrimSpace(raw), 10, 32)
	if err != nil {
		return 0
	}
	if age := time.Duration(n) * time.Second; age < qrEvery {
		return age
	}
	return 0
}

// serverOf is the address a join's Host header names (the server the player typed, which
// DevHub leaves as it is), with Bedrock's port when it has none; "" when it isn't one.
func serverOf(host string) string {
	h, port, err := net.SplitHostPort(host)
	if err != nil {
		h, port = strings.Trim(host, "[]"), "19132"
	}
	if n, err := strconv.Atoi(port); err != nil || n < 1 || n > 65535 {
		return ""
	}
	if h == "" || len(h) > 253 || strings.ContainsAny(h, " /\\@") {
		return ""
	}
	return net.JoinHostPort(h, port)
}

// run serves until it fails; ready (tests) gets the signaling address once listening.
func run(log *slog.Logger, signalAddr, udpAddr, publicIP, keyFile string, ready chan<- string) error {
	key, err := loadOrCreateKey(keyFile)
	if err != nil {
		return fmt.Errorf("identity key: %w", err)
	}
	gateKey = key
	udpConn, err := net.ListenPacket("udp4", udpAddr)
	if err != nil {
		return fmt.Errorf("listen UDP: %w", err)
	}
	var se webrtc.SettingEngine
	var players net.PacketConn = udpConn
	if frontSecret != "" {
		players = newListedConn(udpConn) // the server list's pings share the port
	}
	se.SetICEUDPMux(webrtc.NewICEUDPMux(nil, counted{players}))
	se.SetNAT1To1IPs([]string{publicIP}, webrtc.ICECandidateTypeHost)
	se.SetNetworkTypes([]webrtc.NetworkType{webrtc.NetworkTypeUDP4})
	se.SetICEMulticastDNSMode(ice.MulticastDNSModeDisabled) // the public address is announced
	// ICE says where a join stops (checking, connected, failed): one line per change.
	lf := logging.NewDefaultLoggerFactory()
	lf.DefaultLogLevel = logging.LogLevelWarn
	lf.ScopeLevels["ice"] = logging.LogLevelInfo
	se.LoggerFactory = lf
	if net.ParseIP(publicIP).IsLoopback() {
		se.SetIncludeLoopbackCandidate(true) // tests, on one machine
	}
	api := webrtc.NewAPI(webrtc.WithSettingEngine(se))

	handler := endpoint.HandlerConfig{Logger: log}.New()
	msgs := &messages{m: map[string]entry{}}
	signalLog = log

	hook := &packHook{log: log}
	packs, err := gatePacks()
	if err != nil {
		return fmt.Errorf("pack: %w", err)
	}
	network := minecraft.NetherNet{Signaling: handler, ListenConfig: nethernet.ListenConfig{
		Log: log,
		API: api,
		IssueServerIdentity: func(context.Context) (*nethernet.Identity, error) {
			return nethernet.ServerIdentity(key, "self")
		},
	}}
	// Xbox accounts are checked (verifyXbox) so that the gate may log in to a game server
	// behind it for the player. Without Microsoft's keys (no network), the gate still shows
	// its message, but lets nobody through.
	listen := func(auth bool) (*minecraft.Listener, error) {
		return minecraft.ListenConfig{
			AuthenticationDisabled: !auth,
			TexturePacksRequired:   true,
			DisableReaderLimits:    true, // a big world asks for more than 1024 sub-chunks at once
			FetchResourcePacks:     hook.fetch,
			ErrorLog:               log,
			ResourcePacks:          packs,
		}.ListenNetwork(anonymous{network}, "")
	}
	l, err := listen(verifyXbox)
	xboxChecked = err == nil && verifyXbox
	if err != nil && verifyXbox {
		log.Warn("comptes Xbox non vérifiables : la porte montre son message mais ne relaie personne", "err", err)
		l, err = listen(false)
	}
	if err != nil {
		return fmt.Errorf("listen NetherNet: %w", err)
	}
	// Signaling opens only now: a join that came while the listener was still starting (the
	// Xbox keys take a moment to fetch) had its offer dropped, and the game showed « Door ».
	// DevHub waits for this port before it hands a join over.
	tcp, err := net.Listen("tcp", signalAddr)
	if err != nil {
		return fmt.Errorf("listen signaling: %w", err)
	}
	server := &http.Server{
		Handler:           withMessage(handler, msgs),
		ReadHeaderTimeout: 5 * time.Second,
		ReadTimeout:       10 * time.Second,
		IdleTimeout:       30 * time.Second,
	}
	go func() { _ = server.Serve(tcp) }()
	if ready != nil {
		ready <- tcp.Addr().String()
	}
	for {
		c, err := l.Accept()
		if err != nil {
			return fmt.Errorf("accept: %w", err)
		}
		conn := c.(*minecraft.Conn)
		id := ""
		if a, ok := conn.RemoteAddr().(*nethernet.Addr); ok {
			id = a.NetworkID
		}
		log.Info("joueur connecté (pack reçu)", "networkID", id, "addr", conn.RemoteAddr())
		go func() {
			defer playerIn()()
			admit(log.With("networkID", id), l, conn, msgs.take(id))
		}()
	}
}

// admit sends a player their way: through the gate to the game server when it is behind the
// gate (DevHub answers with its address) and their access is open, or into the gate's world
// built from the game server's own, to switch to it once they open their access; otherwise
// the message and the transfer, as for any game server.
func admit(log *slog.Logger, l *minecraft.Listener, conn *minecraft.Conn, e entry) {
	typed.Store(conn, e.server)
	defer typed.Delete(conn)
	if e.token != "" && (xboxChecked || !verifyXbox) {
		upstream, open, err := check(e.token)
		if err != nil {
			log.Warn("DevHub ne répond pas", "err", err)
		}
		switch {
		case open:
			proxyDirect(log, l, conn, e.text, upstream, e.token, e.server)
			return
		case upstream != "":
			began := time.Now()
			data, err := probeCached(upstream, conn)
			if err == nil {
				log.Info("monde du serveur lu", "durée", time.Since(began).Round(time.Millisecond))
				turnAwayThenSwitch(log, l, conn, e.text, e.token, e.server, e.issued, data)
				return
			}
			log.Warn("serveur de jeu injoignable", "err", err)
		}
	}
	turnAway(log, l, conn, e.text, e.server)
}

// unknownMessage is shown to a player DevHub said nothing about (tests set one with a QR code).
var unknownMessage = defaultMessage

// signalLog notes each offer (set by run).
var signalLog *slog.Logger

// withMessage notes the message DevHub added to a player's offer (the first header of that
// name: DevHub's, written before the player's own).
func withMessage(next http.Handler, msgs *messages) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if frontSecret != "" {
			// In the game's project (front mode): the server list goes to the game server,
			// a join gets DevHub's message for its address; nothing else is served.
			switch {
			case r.Method == http.MethodGet:
				frontList(w, r)
				return
			case r.Method == http.MethodPost && strings.HasPrefix(r.URL.Path, "/v1/join/"):
				w.Header().Set("Connection", "close")
				frontJoin(r, msgs)
				next.ServeHTTP(w, r)
				return
			}
			next.ServeHTTP(w, r)
			return
		}
		if r.Method == http.MethodGet && r.URL.Path == "/devhub/stats" {
			serveStats(w)
			return
		}
		if r.Method == http.MethodGet && r.URL.Path == "/devhub/picture.png" {
			// A player's own text as the pack draws it (`picture`), for DevHub, which serves
			// it to the game (`/a/<code>/b/…`): this port only answers on the server itself.
			text := r.URL.Query().Get("t")
			data, err := picture(r.URL.Query().Get("kind"), text)
			if err != nil || len(text) > 200 {
				http.NotFound(w, r)
				return
			}
			w.Header().Set("Content-Type", "image/png")
			_, _ = w.Write(data)
			return
		}
		if r.Method == http.MethodPost && strings.HasPrefix(r.URL.Path, "/v1/join/") {
			// One request per connection (DevHub relays each one after checking the address).
			w.Header().Set("Connection", "close")
			if signalLog != nil {
				signalLog.Info("offre reçue", "networkID", strings.TrimPrefix(r.URL.Path, "/v1/join/"), "message", r.Header.Get("X-DevHub-Message") != "", "proxy", r.Header.Get("X-DevHub-Check") != "")
			}
			token := r.Header.Get("X-DevHub-Check")
			if len(token) > 128 {
				token = ""
			}
			text := ""
			if raw := r.Header.Get("X-DevHub-Message"); raw != "" {
				if b, err := base64.StdEncoding.DecodeString(raw); err == nil && len(b) <= maxMessage {
					text = string(b)
				}
			}
			if text != "" || token != "" {
				if text == "" {
					text = unknownMessage
				}
				msgs.put(strings.TrimPrefix(r.URL.Path, "/v1/join/"), text, serverOf(r.Host), token, linkAge(r.Header.Get("X-DevHub-Age")))
			}
		}
		next.ServeHTTP(w, r)
	})
}

// turnAway shows the message on the game's disconnect screen. TEMPORARY test of the font
// pack (DevHub draws the QR code with its glyphs): every other join is sent away before
// entering the world (A), the others just after (B), to see when the pack is still active.
func turnAway(log *slog.Logger, l *minecraft.Listener, conn *minecraft.Conn, message, server string) {
	defer conn.Close()
	text := textOnly(message)
	err := conn.StartGameTimeout(minecraft.GameData{
		WorldName:      "DevHub",
		PlayerPosition: mgl32.Vec3{0, 100, 0},
		WorldGameMode:  2,
		Difficulty:     0,
	}, 15*time.Second)
	if err != nil {
		log.Warn("monde non ouvert", "err", err)
		goodbye(conn, text)
		return
	}
	defer hideWorld(conn)()
	log.Info("joueur dans le monde, formulaire envoyé")
	answered := showForm(conn, message, formWait)
	if answered == opened && server != "" {
		showTransfer(conn, message)
		if transfer(conn, server) {
			log.Info("joueur transféré vers le serveur", "serveur", server)
			// Let the game read the transfer before the connection closes.
			time.Sleep(2 * time.Second)
			return
		}
	}
	// The form showed the message: back to the menu, without the game's disconnection screen.
	log.Info("joueur renvoyé au menu", "formulaire", answered)
	goodbye(conn, farewell(conn, message))
}

// goodbye sends the player away, back to the game's menu when message is "" (the game's own
// way out, as "Quitter" does), and lets the game read it before the connection closes:
// closed at once, the packet could be lost, and the game shows its connection-lost screen.
func goodbye(conn *minecraft.Conn, message string) {
	// The game shows its error screen even when told to go straight back to the menu (tried:
	// reasons 0, 14, 40, 41 and 140): a player sent away gets a message of DevHub's instead
	// (`farewell`), with the plain "disconnected" reason.
	reason := packet.DisconnectReasonDisconnected
	_ = conn.WritePacket(&packet.Disconnect{
		Reason:                  reason,
		HideDisconnectionScreen: message == "",
		Message:                 message,
	})
	_ = conn.Flush()
	select {
	case <-conn.Context().Done(): // the game left
	case <-time.After(goodbyeWait):
	}
	_ = conn.Close()
}

// french says whether the player's game is in French (its language is known from the login).
func french(conn *minecraft.Conn) bool {
	return strings.HasPrefix(strings.ToLower(conn.ClientData().LanguageCode), "fr")
}

// farewell is what « Fermer » leaves on the game's disconnection screen (the pack is gone
// there): a word of DevHub's in the game's language, and the link, to open access later.
func farewell(conn *minecraft.Conn, message string) string {
	link := formLang(message, "", true)["devhub.link"]
	text := "See you soon!"
	if french(conn) {
		text = "À bientôt !"
		if link != "" {
			return text + "\n\nPour entrer, connecte-toi sur " + link
		}
		return text
	}
	if link != "" {
		return text + "\n\nTo join, sign in at " + link
	}
	return text
}

// goodbyeWait is how long the game has to leave by itself once told to.
var goodbyeWait = 3 * time.Second

// hideWorld keeps the empty world out of sight while forms come and go: no HUD (hotbar,
// crosshair…) and the screen covered by a camera fade the colour of the gate's screens, so
// that the moment between two forms (the game closes a form as soon as a button is pressed,
// before the gate can send the next one) looks like the form's own background. A fade can't
// be cut short (a new one ends when both would end), so the curtain is short and drawn again
// every half second until the returned stop is called (or the player leaves): it is gone
// soon after.
func hideWorld(conn *minecraft.Conn) (stop func()) {
	var mu sync.Mutex
	stopped := false
	draw := func() {
		mu.Lock()
		defer mu.Unlock()
		if !stopped {
			curtain(conn)
		}
	}
	draw()
	done := make(chan struct{})
	go func() {
		tick := time.NewTicker(curtainEvery)
		defer tick.Stop()
		for {
			select {
			case <-done:
				return
			case <-conn.Context().Done():
				return
			case <-tick.C:
				draw()
			}
		}
	}()
	// Once stop returns, nothing more is drawn (the HUD shown again stays shown).
	return func() {
		mu.Lock()
		defer mu.Unlock()
		if !stopped {
			stopped = true
			close(done)
		}
	}
}

// curtainColour is the gate's background (pack/textures/devhub/bg.png).
var curtainColour = color.RGBA{R: 18, G: 18, B: 17, A: 255}

// curtainHold is how long the curtain holds (s); curtainEvery draws it again well before it
// ends. Once stopped, it ends within curtainHold.
const curtainHold = 1.5

var curtainEvery = 500 * time.Millisecond

// curtain covers the screen at once with the gate's background colour, for curtainHold s,
// and hides the HUD.
func curtain(conn *minecraft.Conn) {
	// The HUD hidden again each time too: the game may show its touch controls again when a
	// form closes (what the game lets a server hide: not the D-pad, MCPE-184157).
	var all []int32
	for e := int32(packet.HudElementPaperDoll); e <= packet.HudElementItemText; e++ {
		all = append(all, e)
	}
	_ = conn.WritePacket(&packet.SetHud{Elements: all, Visibility: packet.HudVisibilityHide})
	_ = conn.WritePacket(&packet.CameraInstruction{Fade: protocol.Option(protocol.CameraInstructionFade{
		TimeData: protocol.Option(protocol.CameraFadeTimeData{WaitDuration: curtainHold}),
		Colour:   protocol.Option(curtainColour),
	})})
	_ = conn.Flush()
}

// formWait is how long the form stays before the player is sent away anyway (20 min,
// Mathéo's choice).
var formWait = 20 * time.Minute

// transfer sends the player to the server they typed: if their address is open by now, DevHub
// lets them in; if not, they are shown the message again.
func transfer(conn *minecraft.Conn, server string) bool {
	host, port, err := net.SplitHostPort(server)
	if err != nil {
		return false
	}
	n, err := strconv.Atoi(port)
	if err != nil {
		return false
	}
	return conn.WritePacket(&packet.Transfer{Address: host, Port: uint16(n)}) == nil
}

// transferID names the transfer screen, the gate's second form.
const transferID = 2

// showTransfer shows, just before the transfer, the pack's "Connexion au serveur…" screen
// (`devhub_transfer` in ui/server_form.json, for the game's custom forms): the game drops the
// gate's pack as soon as it leaves, and its own connecting screen can't be drawn over. No
// wait beyond the moment the game needs to draw it (Mathéo's choice).
// transferForm is the transfer screen's form: « Connexion au serveur… » and the pack's
// spinner (`devhub_transfer`).
// leaving: the player just left the QR form for it, which then fades out over the transfer
// screen (`devhub_ghost`, drawn from the same content and buttons; Mathéo's choice: a fade
// only on the way to « Connexion au serveur… », the game's own screen animation also played
// when the form came back with the spinner).
func transferForm(message, server string, leaving bool) []byte {
	title := "Connexion au serveur…"
	if !strings.Contains(message, "Serveur privé") {
		title = "Connecting to the server…"
	}
	if base := imageBase(message); base != "" && len(qrModules(message)) > 0 {
		// The pack's screen (no address any more, Mathéo's choice: logo, text and a bar that
		// slides, the card fading in over the portal's background).
		content, buttons := "", []map[string]any{}
		if leaving {
			if drawn := drawnContent(message); drawn != "" {
				content, buttons = drawn, formButtons(message, false)
			}
		}
		data, _ := json.Marshal(map[string]any{
			"type":    "form",
			"title":   tr("devhub.transfer.title"), // the pack's text, in the game's language
			"content": content,
			"buttons": buttons,
		})
		return data
	}
	data, _ := json.Marshal(map[string]any{
		"type":    "custom_form",
		"title":   title,
		"content": []map[string]any{{"type": "label", "text": ""}},
	})
	return data
}

// imageBase is where DevHub serves the pictures of this message's link (its QR code, the
// link and the address as text, `/a/<code>/b/…`), or "" without a link of that kind. The
// game downloads them: the gate's pack stays the same for every player, and a new QR code
// never adds a pack to the game's cache.
func imageBase(message string) string {
	link := formLang(message, "", true)["devhub.link"]
	if !strings.Contains(link, "/a/") {
		return ""
	}
	if !strings.Contains(link, "://") {
		link = "https://" + link
	}
	return link + "/b/"
}

// carrier is a button the pack never shows as one: its image, downloaded by the game, is
// drawn where the pack puts that name (`devhub:qr` on the card, `devhub:link` in the link's
// box, `devhub:addr` on the transfer screen).
func carrier(name, src string) map[string]any {
	return map[string]any{"text": "devhub:" + name, "image": map[string]any{"type": "url", "data": src}}
}

// typed is the address each player typed, by connection: the transfer screen shows it.
var typed sync.Map

func typedServer(conn *minecraft.Conn) string {
	s, _ := typed.Load(conn)
	v, _ := s.(string)
	return v
}

// showTransfer shows the transfer screen and leaves the game the time to draw it.
func showTransfer(conn *minecraft.Conn, message string) {
	sendTransfer(conn, message, true)
	time.Sleep(transferShown)
}

// reopenTransfer sends the transfer screen: again when the player closed it (Échap), so
// that the gate's empty world never shows while the game server is joined.
func reopenTransfer(conn *minecraft.Conn, message string) {
	sendTransfer(conn, message, false)
}

func sendTransfer(conn *minecraft.Conn, message string, leaving bool) {
	_ = conn.WritePacket(&packet.ModalFormRequest{FormID: transferID, FormData: transferForm(message, typedServer(conn), leaving)})
	_ = conn.Flush()
}

// transferShown is how long the game has to draw the transfer screen.
var transferShown = 400 * time.Millisecond

// opened is showForm's answer when the player pressed "J'ai ouvert l'accès".
const opened = "accès ouvert"

// pressed is the button a form response names, or -1 (closed, or not a button).
func pressed(r *packet.ModalFormResponse) int {
	data, ok := r.ResponseData.Value()
	if !ok {
		return -1
	}
	var i int
	if json.Unmarshal(data, &i) != nil {
		return -1
	}
	return i
}

// formButtons are the form's two buttons: the first sends the player to the server, the
// second closes the form. In the message's language. `waiting`: the player pressed the first
// while their access wasn't open yet, and it shows the pack's spinner instead of its text
// (`devhub_button_spin`) until the access opens.
func formButtons(message string, waiting bool) []map[string]any {
	// Their images are the pack's: DevHub's orange for the first, dark for the other.
	first := map[string]any{"type": "path", "data": "textures/devhub/btn"}
	other := map[string]any{"type": "path", "data": "textures/devhub/btn2"}
	if len(qrModules(message)) > 0 {
		// The pack's texts, in the game's language.
		// The game's own quit can't be bound to a form button (tried: `button.menu_quit` does
		// nothing in a server form): « Fermer » answers the gate, which sends the player away.
		// Their texts are images of the pack too (`textScreens`): the button's text names one.
		open := buttonText("open")
		if waiting {
			open = buttonText("wait")
		}
		buttons := []map[string]any{{"text": open, "image": first}, {"text": buttonText("close"), "image": other}}
		if base := imageBase(message); base != "" && drawnContent(message) == "" {
			// The QR code and the link: pictures DevHub serves, drawn by the pack on the card
			// and in the link's box, when the pack can't draw them itself from the form's
			// text (`drawnContent`).
			buttons = append(buttons, carrier("qr", base+"qr.png"), carrier("link", base+"link.png"))
		}
		return buttons
	}
	if !strings.Contains(message, "Serveur privé") {
		return []map[string]any{{"text": "I've opened access", "image": first}, {"text": "Close", "image": other}}
	}
	return []map[string]any{{"text": "J'ai ouvert l'accès", "image": first}, {"text": "Fermer", "image": other}}
}

// tr is a form text the game reads from the pack's language files (`texts/<langue>.lang`), in
// its own language. The pack's labels for the titles are its own keys too.
func tr(key string) string {
	return key // the game reads a form text that is a key in the language files (rawtext is shown as it is)
}

// formID names the gate's only form.
const formID = 1

// showForm shows the message in a server form (the font pack is active in the world, so its
// QR code glyphs can be drawn there) until the player closes it or `wait` passes. The game
// drops a form sent while it is still loading the world, so it is sent again every few
// seconds until it is answered.
func showForm(conn *minecraft.Conn, message string, wait time.Duration) string {
	answer, _ := showFormUntil(conn, message, wait, false, nil, nil)
	return answer
}

// resend is how often the form is sent again (the game drops one sent while it loads).
var resend = 3 * time.Second

// qrEvery is how long a QR code (and its link) stays on the form: then the gate asks DevHub
// for new ones (`fresh`) and shows the form again with them; under the QR code, the pack
// counts down to it (`countdown`). 15 min (Mathéo's choice: the game closes and opens the form
// again to change it, the cursor gone for a moment).
var qrEvery = 15 * time.Minute

// renewal renews a form's QR code and link (`showFormUntil`): ask gives the message with new
// ones; issued is when the shown ones were given. A form shown again (after « J'ai ouvert
// l'accès ») keeps them while they last, and its countdown the time left.
type renewal struct {
	ask    func() (string, error)
	issued time.Time
}

// left is how long the shown QR code still has.
func (r *renewal) left() time.Duration { return qrEvery - time.Since(r.issued) }

// renew gives the message with a new QR code, or message itself if DevHub doesn't answer
// (tried again after qrEvery).
func (r *renewal) renew(message string) string {
	r.issued = time.Now()
	if m, err := r.ask(); err == nil && m != "" {
		return m
	}
	return message
}

// autoOpened is showFormUntil's answer when ready said the access was opened (from a phone,
// say) while the form was up: the gate closed the form itself.
const autoOpened = "accès ouvert ailleurs"

// drawnBody is the form's text when the pack draws the QR code and the link (`drawnQR`,
// `drawnLink`: nothing to download), with the countdown (`drawnCountdown`) when they renew,
// and `waitMark` when the form comes back `still` (with the button's spinner, or after
// Échap: the pack then shows the card without its opening animations; with the spinner, only
// it fades in). "" when the pack can't draw them.
func drawnBody(message string, fresh *renewal, still bool) string {
	body := drawnContent(message)
	if body == "" {
		return ""
	}
	if fresh != nil {
		body += timerMark(int(fresh.left() / time.Second))
	}
	if still {
		body += waitMark
	}
	return body
}

// showFormUntil is showForm that also asks ready, every few seconds (every second while
// `waiting`, the button's spinner up), whether the player may go on without pressing
// anything: then it closes the form and answers autoOpened. With fresh, the QR code and the
// link renew when theirs ends (`renewal`), and the form is shown again with them. It returns the answer and the message last shown.
func showFormUntil(conn *minecraft.Conn, message string, wait time.Duration, waiting bool, ready func() bool, fresh *renewal) (string, string) {
	if fresh != nil && fresh.left() <= 0 {
		message = fresh.renew(message)
	}
	// still: the form shown again after Échap, without the card's opening animations (as
	// after « J'ai ouvert l'accès », Mathéo's ask).
	still := false
	form := func() []byte {
		title, body, _ := strings.Cut(formText(message), "\n")
		if len(qrModules(message)) > 0 {
			title = tr("devhub.title") // the pack's text, in the game's language
		}
		buttons := formButtons(message, waiting)
		if drawn := drawnBody(message, fresh, waiting || still); drawn != "" {
			body = drawn
		}
		data, _ := json.Marshal(map[string]any{
			"type":    "form",
			"title":   title,
			"content": body,
			"buttons": buttons,
		})
		return data
	}
	data := form()
	answers := make(chan string, 1)
	var stopped atomic.Bool
	// The form closed by the gate to show it again (new QR code): the game's answer to that
	// close isn't the player's.
	var renewing atomic.Int32
	renewed := make(chan struct{}, 1)
	// The game refused a form (busy): right after a renewal, it is sent again at once.
	refused := make(chan struct{}, 1)
	var renewedAt time.Time
	var retry <-chan time.Time
	escaped := make(chan struct{}, 1)
	reading := make(chan struct{})
	go func() {
		defer close(reading)
		for {
			pk, err := conn.ReadPacket()
			if err != nil || stopped.Load() {
				return
			}
			if r, ok := pk.(*packet.ModalFormResponse); ok && r.FormID == formID {
				if reason, busy := r.CancelReason.Value(); busy && reason == packet.ModalFormCancelReasonUserBusy {
					select {
					case refused <- struct{}{}:
					default:
					}
					continue
				}
				if pressed(r) < 0 && renewing.Load() > 0 {
					renewing.Add(-1)
					select {
					case renewed <- struct{}{}:
					default:
					}
					continue
				}
				if pressed(r) < 0 {
					// Closed with Échap: shown again (only « Fermer » sends the player away).
					select {
					case escaped <- struct{}{}:
					default:
					}
					continue
				}
				answer := "fermé"
				if pressed(r) == 0 {
					answer = opened
				}
				select {
				case answers <- answer:
				default:
				}
				return
			}
		}
	}()
	deadline := time.After(wait)
	every := resend
	if waiting {
		every = resend / 3
	}
	tick := time.NewTicker(every)
	defer tick.Stop()
	var renew <-chan time.Time
	var renewTimer *time.Timer
	if fresh != nil {
		renewTimer = time.NewTimer(max(fresh.left(), 0))
		defer renewTimer.Stop()
		renew = renewTimer.C
	}
	var sent time.Time
	for {
		if time.Since(sent) >= resend-every/2 {
			_ = conn.WritePacket(&packet.ModalFormRequest{FormID: formID, FormData: data})
			_ = conn.Flush()
			sent = time.Now()
		}
		select {
		case a := <-answers:
			return a, message
		case <-deadline:
			return "délai dépassé", message
		case <-escaped:
			// The same QR code, its countdown from the time left, the card still.
			waiting, still = false, true
			data = form()
			// At once: the game refuses a form while it is still closing the last one
			// (busy), and each refusal is sent again 100 ms later (`refused`), instead of at
			// the next resend, seconds later (Mathéo saw the wait).
			_ = conn.WritePacket(&packet.ModalFormRequest{FormID: formID, FormData: data})
			_ = conn.Flush()
			sent, renewedAt = time.Now(), time.Now()
		case <-renew:
			m := fresh.renew(message)
			renewTimer.Reset(qrEvery)
			if m == message {
				continue
			}
			// The new form isn't an answer to « J'ai ouvert l'accès »: no spinner.
			message, waiting, still = m, false, false
			data = form()
			// The game shows a form sent while one is up only once that one is closed: close
			// it and send the new one in the same batch, without waiting for the game's
			// answer to the close (a round trip, and the empty screen meanwhile).
			renewing.Add(1)
			_ = conn.WritePacket(&packet.ClientBoundCloseForm{})
			_ = conn.WritePacket(&packet.ModalFormRequest{FormID: formID, FormData: data})
			_ = conn.Flush()
			sent, renewedAt = time.Now(), time.Now()
		case <-renewed:
			// The game's answer to the close: nothing to do.
		case <-refused:
			if time.Since(renewedAt) < 2*time.Second {
				retry = time.After(100 * time.Millisecond)
			}
		case <-retry:
			sent = time.Time{}
		case <-tick.C:
			if ready != nil && ready() {
				stopped.Store(true)
				_ = conn.WritePacket(&packet.ClientBoundCloseForm{})
				_ = conn.Flush()
				// The game answers the closed form: that answer ends the reader, which must
				// not read the packets meant for what comes next.
				select {
				case <-reading:
				case <-time.After(2 * time.Second):
				}
				return autoOpened, message
			}
		}
	}
}

// textOnly is the message without its QR code (the glyph lines and the line before them),
// for the disconnect screen, where the font pack no longer applies.
func textOnly(message string) string {
	lines := strings.Split(message, "\n")
	for i, line := range lines {
		if strings.ContainsFunc(line, func(r rune) bool { return r >= 0xE900 && r <= 0xE903 }) {
			if i > 0 {
				i--
			}
			return strings.TrimRight(strings.Join(lines[:i], "\n"), "\n")
		}
	}
	return message
}

func loadOrCreateKey(path string) (*ecdsa.PrivateKey, error) {
	if b, err := os.ReadFile(path); err == nil {
		blk, _ := pem.Decode(b)
		if blk == nil {
			return nil, errors.New("invalid PEM in " + path)
		}
		return x509.ParseECPrivateKey(blk.Bytes)
	}
	key, err := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	if err != nil {
		return nil, err
	}
	der, err := x509.MarshalECPrivateKey(key)
	if err != nil {
		return nil, err
	}
	if err := os.WriteFile(path, pem.EncodeToMemory(&pem.Block{Type: "EC PRIVATE KEY", Bytes: der}), 0o600); err != nil {
		return nil, err
	}
	return key, nil
}

// packFiles are the gate's pack (`gatePack`): the full-screen form in DevHub's look
// (`ui/server_form.json`: dark background, text and buttons on the left, the QR code on a
// white card on the right) and its images (rounded nine-slices, logo).
//
//go:embed pack
var packFiles embed.FS

// qrModules reads the QR code DevHub wrote in the message, with the glyphs U+E900 to U+E903
// (two modules per character: top, bottom), as rows of dark modules.
func qrModules(message string) [][]bool {
	var rows [][]bool
	for _, line := range strings.Split(message, "\n") {
		if !strings.ContainsFunc(line, isQRGlyph) {
			continue
		}
		var top, bottom []bool
		for _, r := range line {
			if !isQRGlyph(r) {
				continue
			}
			v := r - 0xE900
			top = append(top, v&2 != 0)
			bottom = append(bottom, v&1 != 0)
		}
		rows = append(rows, top, bottom)
	}
	if len(rows) > 0 && len(rows) > len(rows[0]) {
		rows = rows[:len(rows[0])] // the last line's bottom half past an odd width
	}
	return rows
}

func isQRGlyph(r rune) bool { return r >= 0xE900 && r <= 0xE903 }

// formText is the message without its QR code lines: the image is drawn under the text.
func formText(message string) string {
	var out []string
	for _, line := range strings.Split(message, "\n") {
		if !strings.ContainsFunc(line, isQRGlyph) {
			out = append(out, line)
		}
	}
	return strings.TrimRight(strings.Join(out, "\n"), "\n")
}

// formLang are the texts of the pack's form (`devhub.*`: title, buttons, and the labels of
// `ui/server_form.json`), in French or in English: the pack has a language file for each
// language of the game, so each player reads them in their game's language. The link is read
// from the message.
func formLang(message, server string, french bool) map[string]string {
	link := ""
	for _, line := range strings.Split(formText(message), "\n") {
		if l := strings.TrimSpace(line); link == "" && !strings.Contains(l, " ") && strings.Contains(l, "/") {
			link = l
		}
	}
	say := func(f, e string) string {
		if french {
			return f
		}
		return e
	}
	return map[string]string{
		"devhub.title": say("Serveur privé", "Private server"),
		"devhub.intro": say("Ce serveur est protégé par DevHub. Connecte-toi pour y entrer.", "This server is protected by DevHub. Sign in to join it."),
		"devhub.link":  link,
		"devhub.step1": say("Ouvre ce lien, ou scanne le QR code", "Open this link, or scan the QR code"),
		"devhub.step2": say("Connecte-toi et ouvre l'accès", "Sign in and open access"),
		"devhub.step3": say("Reviens et rejoins le serveur", "Come back and join the server"),
		"devhub.open":  say("J'ai ouvert l'accès", "I've opened access"),
		"devhub.close": say("Fermer", "Close"),
		"devhub.foot":  say("Protégé par DevHub", "Protected by DevHub"),
		// Under the QR code: the countdown to the next one (`countdown`).
		"devhub.renew": say("Nouveau code dans", "New code in"),
		// While the game downloads the link's picture.
		"devhub.loading": say("Chargement…", "Loading…"),
		// The transfer screen, after « J'ai ouvert l'accès ».
		"devhub.transfer.title":  say("Connexion au serveur…", "Connecting to the server…"),
		"devhub.transfer.text":   say("Ton accès est ouvert. Chargement du monde.", "Your access is open. Loading the world."),
		"devhub.transfer.server": server,
	}
}

// langFile is a pack language file with the form's texts.
func langFile(texts map[string]string) []byte {
	keys := make([]string, 0, len(texts))
	for k := range texts {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	var b strings.Builder
	for _, k := range keys {
		// One line each: a new line would end the value.
		b.WriteString(k + "=" + strings.NewReplacer("\n", " ", "\r", " ").Replace(texts[k]) + "\t#\n")
	}
	return []byte(b.String())
}

// packLanguages are the game's languages the pack has a file for: French for French, English
// for the others.
var packLanguages = []string{"en_US", "en_GB", "fr_FR", "fr_CA", "de_DE", "es_ES", "es_MX", "it_IT", "pt_BR", "pt_PT", "nl_NL", "pl_PL", "ru_RU", "uk_UA", "tr_TR", "sv_SE", "da_DK", "nb_NO", "fi_FI", "cs_CZ", "sk_SK", "hu_HU", "el_GR", "bg_BG", "ja_JP", "ko_KR", "zh_CN", "zh_TW", "id_ID"}

// gatePack is the gate's pack in one language: the same for every player (its UUID is
// drawn from its content), so the game downloads it once. What is the player's own (the QR
// code, the link, the address they typed) comes as pictures DevHub serves (`imageBase`). It
// restyles only the gate's forms (`onlyOurForms`): a player who goes on to the game server
// in the same connection keeps the game's look for that server's forms, and its font.
func gatePack(french bool) (*resource.Pack, error) {
	fr, en := langFile(formLang("", "", true)), langFile(formLang("", "", false))
	images := map[string][]byte{}
	languages, _ := json.Marshal(packLanguages)
	files := map[string][]byte{
		"texts/languages.json": languages,
	}
	for _, l := range packLanguages {
		files["texts/"+l+".lang"] = en
		if strings.HasPrefix(l, "fr_") {
			files["texts/"+l+".lang"] = fr
		}
	}
	err := fs.WalkDir(packFiles, "pack", func(path string, d fs.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return err
		}
		name := strings.TrimPrefix(path, "pack/")
		data, err := packFiles.ReadFile(path)
		if err == nil && name == "ui/server_form.json" {
			// The texts as images (`textScreens`): the pack never changes the game's font.
			data, err = textScreens(data, formLang("", "", french), images)
			if err == nil {
				data, err = onlyOurForms(data)
			}
		}
		files[name] = data
		return err
	})
	if err != nil {
		return nil, err
	}
	for name, data := range images {
		files[name] = data
	}
	names := make([]string, 0, len(files))
	for name := range files {
		names = append(names, name)
	}
	sort.Strings(names)
	sum := sha256.New()
	for _, name := range names {
		sum.Write([]byte(name))
		sum.Write(files[name])
	}
	digest := sum.Sum([]byte(packDescription(french)))
	manifest := fmt.Sprintf(`{"format_version":2,"header":{"name":"DevHub","description":%q,"uuid":%q,"version":[1,0,0],"min_engine_version":[1,20,0]},"modules":[{"type":"resources","uuid":%q,"version":[1,0,0]}]}`, packDescription(french), uuidOf(digest, "header"), uuidOf(digest, "module"))
	files["manifest.json"] = []byte(manifest)
	// Encrypted (`encryptPack`): the game gets the key with the pack.
	key, err := encryptPack(files, uuidOf(digest, "header"), digest)
	if err != nil {
		return nil, err
	}
	names = sortedNames(files)
	var zipped bytes.Buffer
	z := zip.NewWriter(&zipped)
	for _, name := range names {
		// Encrypted bytes don't compress: stored as they are.
		method := zip.Store
		if plainFiles[name] {
			method = zip.Deflate
		}
		// A fixed time: the same files make the same zip.
		w, err := z.CreateHeader(&zip.FileHeader{Name: name, Method: method, Modified: time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC)})
		if err != nil {
			return nil, err
		}
		if _, err := w.Write(files[name]); err != nil {
			return nil, err
		}
	}
	if err := z.Close(); err != nil {
		return nil, err
	}
	p, err := resource.Read(bytes.NewReader(zipped.Bytes()))
	if err != nil {
		return nil, err
	}
	return p.WithContentKey(key), nil
}

// sortedNames are a pack's file names, in order.
func sortedNames(files map[string][]byte) []string {
	names := make([]string, 0, len(files))
	for name := range files {
		names = append(names, name)
	}
	sort.Strings(names)
	return names
}

// uuidOf is a UUID drawn from a digest of the pack's content (and what it names).
func uuidOf(digest []byte, what string) string {
	h := sha256.Sum256(append(append([]byte{}, digest...), what...))
	b := h[:16]
	b[6] = b[6]&0x0f | 0x40
	b[8] = b[8]&0x3f | 0x80
	return fmt.Sprintf("%x-%x-%x-%x-%x", b[0:4], b[4:6], b[6:8], b[8:10], b[10:])
}

// onlyOurForms makes the pack's forms apply to the gate's own forms only (their title is one
// of the pack's keys): any other form, the game server's, keeps the game's layout.
func onlyOurForms(screen []byte) ([]byte, error) {
	var ui map[string]any
	if err := json.Unmarshal(screen, &ui); err != nil {
		return nil, err
	}
	content, _ := ui["main_screen_content"].(map[string]any)
	controls, _ := content["controls"].([]any)
	if len(controls) == 0 {
		return nil, errors.New("server_form.json: no factory")
	}
	factory, _ := controls[0].(map[string]any)["server_form_factory"].(map[string]any)
	if factory == nil {
		return nil, errors.New("server_form.json: no factory")
	}
	factory["control_ids"] = map[string]any{
		"long_form":   "@server_form.devhub_or_long_form",
		"custom_form": "@server_form.custom_form",
	}
	shown := func(cond string) []any {
		return []any{
			map[string]any{"binding_name": "#title_text"},
			map[string]any{"binding_type": "view", "source_property_name": cond, "target_property_name": "#visible"},
		}
	}
	// Both of the gate's screens are long forms: the portal and the transfer screen.
	portal, transfer := "(#title_text = 'devhub.title')", "(#title_text = 'devhub.transfer.title')"
	ui["devhub_or_long_form"] = map[string]any{
		"type": "panel",
		"size": []any{"100%", "100%"},
		"controls": []any{
			map[string]any{"devhub@server_form.devhub_form": map[string]any{"bindings": shown(portal)}},
			map[string]any{"transfer@server_form.devhub_transfer": map[string]any{"bindings": shown(transfer)}},
			map[string]any{"game@server_form.long_form": map[string]any{"bindings": shown("(not (" + portal + " or " + transfer + "))")}},
		},
	}
	return json.Marshal(ui)
}

// packHook gives each player the gate's pack in their game's language.
type packHook struct {
	log *slog.Logger
}

// packDescription tells the gate's two packs apart (`fetch`).
func packDescription(french bool) string {
	if french {
		return "DevHub fr"
	}
	return "DevHub en"
}

// fetch keeps, of the gate's two packs (one per language, `gatePacks`), the one in the
// game's language, read at login.
func (h *packHook) fetch(_ login.IdentityData, client login.ClientData, current []*resource.Pack) []*resource.Pack {
	want := packDescription(strings.HasPrefix(strings.ToLower(client.LanguageCode), "fr"))
	kept := current[:0]
	for _, p := range current {
		if d := p.Description(); (d == "DevHub fr" || d == "DevHub en") && d != want {
			continue
		}
		kept = append(kept, p)
	}
	return kept
}

// gatePacks are the gate's packs, French and English.
func gatePacks() ([]*resource.Pack, error) {
	var packs []*resource.Pack
	for _, french := range []bool{true, false} {
		p, err := gatePack(french)
		if err != nil {
			return nil, err
		}
		packs = append(packs, p)
	}
	return packs, nil
}

// anonymous is the NetherNet network with the player's NetherNet identity
// left out of the connection. With AuthenticationDisabled, gophertunnel would
// still compare that identity's key with the key of the login, and refuse a
// player whose two keys differ (an offline client, or a test one). The gate
// checks nobody: it only shows a message.
type anonymous struct {
	minecraft.NetherNet
}

func (n anonymous) Listen(address string) (minecraft.NetworkListener, error) {
	l, err := n.NetherNet.Listen(address)
	if err != nil {
		return nil, err
	}
	return anonymousListener{l}, nil
}

type anonymousListener struct {
	minecraft.NetworkListener
}

func (l anonymousListener) Accept() (net.Conn, error) {
	c, err := l.NetworkListener.Accept()
	if err != nil {
		return nil, err
	}
	nc, ok := c.(*nethernet.Conn)
	if !ok {
		return c, nil
	}
	return anonymousConn{nc}, nil
}

// anonymousConn keeps everything gophertunnel uses from a NetherNet
// connection (packets, batch header, no encryption, context, latency, remote
// address) except PublicKey.
type anonymousConn struct{ c *nethernet.Conn }

func (a anonymousConn) Read(b []byte) (int, error)         { return a.c.Read(b) }
func (a anonymousConn) Write(b []byte) (int, error)        { return a.c.Write(b) }
func (a anonymousConn) Close() error                       { return a.c.Close() }
func (a anonymousConn) LocalAddr() net.Addr                { return a.c.LocalAddr() }
func (a anonymousConn) RemoteAddr() net.Addr               { return a.c.RemoteAddr() }
func (a anonymousConn) SetDeadline(t time.Time) error      { return a.c.SetDeadline(t) }
func (a anonymousConn) SetReadDeadline(t time.Time) error  { return a.c.SetReadDeadline(t) }
func (a anonymousConn) SetWriteDeadline(t time.Time) error { return a.c.SetWriteDeadline(t) }
func (a anonymousConn) ReadPacket() ([]byte, error)        { return a.c.ReadPacket() }
func (a anonymousConn) BatchHeader() []byte                { return a.c.BatchHeader() }
func (a anonymousConn) DisableEncryption() bool            { return a.c.DisableEncryption() }
func (a anonymousConn) Context() context.Context           { return a.c.Context() }
func (a anonymousConn) Latency() time.Duration             { return a.c.Latency() }
