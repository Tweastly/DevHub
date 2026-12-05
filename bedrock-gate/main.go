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
// since the game's own blocks are shorter than a line), then a Disconnect with the message.
package main

import (
	"archive/zip"
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"encoding/base64"
	"encoding/pem"
	"errors"
	"flag"
	"fmt"
	"image"
	"image/color"
	"image/png"
	"log/slog"
	"net"
	"net/http"
	"os"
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
	flag.Parse()
	log := slog.New(slog.NewTextHandler(os.Stderr, &slog.HandlerOptions{Level: slog.LevelInfo}))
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
	text string
	at   time.Time
}

func (s *messages) put(id, text string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	now := time.Now()
	for k, e := range s.m {
		if now.Sub(e.at) > messageTTL {
			delete(s.m, k)
		}
	}
	if len(s.m) < 10000 {
		s.m[id] = entry{text, now}
	}
}

func (s *messages) take(id string) string {
	s.mu.Lock()
	defer s.mu.Unlock()
	e, ok := s.m[id]
	delete(s.m, id)
	if !ok || time.Since(e.at) > messageTTL {
		return defaultMessage
	}
	return e.text
}

// run serves until it fails; ready (tests) gets the signaling address once listening.
func run(log *slog.Logger, signalAddr, udpAddr, publicIP, keyFile string, ready chan<- string) error {
	key, err := loadOrCreateKey(keyFile)
	if err != nil {
		return fmt.Errorf("identity key: %w", err)
	}
	udpConn, err := net.ListenPacket("udp4", udpAddr)
	if err != nil {
		return fmt.Errorf("listen UDP: %w", err)
	}
	var se webrtc.SettingEngine
	se.SetICEUDPMux(webrtc.NewICEUDPMux(nil, udpConn))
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
	signalLog = log

	pack, err := fontPack()
	if err != nil {
		return fmt.Errorf("font pack: %w", err)
	}
	network := minecraft.NetherNet{Signaling: handler, ListenConfig: nethernet.ListenConfig{
		Log: log,
		API: api,
		IssueServerIdentity: func(context.Context) (*nethernet.Identity, error) {
			return nethernet.ServerIdentity(key, "self")
		},
	}}
	l, err := minecraft.ListenConfig{
		// Nothing about the player is kept or checked: they only read a message.
		AuthenticationDisabled: true,
		ResourcePacks:          []*resource.Pack{pack},
		TexturePacksRequired:   true,
		ErrorLog:               log,
	}.ListenNetwork(anonymous{network}, "")
	if err != nil {
		return fmt.Errorf("listen NetherNet: %w", err)
	}
	if ready != nil {
		ready <- tcp.Addr().String()
	}
	var joins atomic.Uint64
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
		go turnAway(log.With("networkID", id), l, conn, msgs.take(id), joins.Add(1)%2 == 0)
	}
}

// signalLog notes each offer (set by run).
var signalLog *slog.Logger

// withMessage notes the message DevHub added to a player's offer (the first header of that
// name: DevHub's, written before the player's own).
func withMessage(next http.Handler, msgs *messages) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost && strings.HasPrefix(r.URL.Path, "/v1/join/") {
			if signalLog != nil {
				signalLog.Info("offre reçue", "networkID", strings.TrimPrefix(r.URL.Path, "/v1/join/"), "message", r.Header.Get("X-DevHub-Message") != "")
			}
			if raw := r.Header.Get("X-DevHub-Message"); raw != "" {
				if b, err := base64.StdEncoding.DecodeString(raw); err == nil && len(b) <= maxMessage {
					msgs.put(strings.TrimPrefix(r.URL.Path, "/v1/join/"), string(b))
				}
			}
		}
		next.ServeHTTP(w, r)
	})
}

// turnAway shows the message on the game's disconnect screen. TEMPORARY test of the font
// pack (DevHub draws the QR code with its glyphs): every other join is sent away before
// entering the world (A), the others just after (B), to see when the pack is still active.
func turnAway(log *slog.Logger, l *minecraft.Listener, conn *minecraft.Conn, message string, inWorld bool) {
	defer conn.Close()
	if !inWorld {
		log.Info("joueur renvoyé avant le monde (essai A)")
		_ = l.Disconnect(conn, "(essai A)\n"+message)
		return
	}
	err := conn.StartGameTimeout(minecraft.GameData{
		WorldName:      "DevHub",
		PlayerPosition: mgl32.Vec3{0, 100, 0},
		WorldGameMode:  2,
		Difficulty:     0,
	}, 15*time.Second)
	if err != nil {
		log.Warn("monde non ouvert", "err", err)
	}
	time.Sleep(2 * time.Second)
	log.Info("joueur renvoyé depuis le monde (essai B)")
	_ = l.Disconnect(conn, "(essai B)\n"+message)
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

// Font pack: glyphs U+E900 to U+E903, each two QR modules high (top, bottom: light or dark),
// filling their whole cell, opaque black and white.
const (
	packUUID   = "6f1d8a52-3c1e-4b7a-9d1e-0d5e7b8a9c01"
	moduleUUID = "6f1d8a52-3c1e-4b7a-9d1e-0d5e7b8a9c02"
	glyphCell  = 16
)

func fontPack() (*resource.Pack, error) {
	sheet := image.NewGray(image.Rect(0, 0, 16*glyphCell, 16*glyphCell))
	// E900: light/light, E901: light/dark, E902: dark/light, E903: dark/dark.
	for i, rows := range [4][2]bool{{true, true}, {true, false}, {false, true}, {false, false}} {
		for y := 0; y < glyphCell; y++ {
			v := uint8(0)
			if rows[y*2/glyphCell] {
				v = 255
			}
			for x := 0; x < glyphCell; x++ {
				sheet.SetGray(i*glyphCell+x, y, color.Gray{Y: v})
			}
		}
	}
	var img bytes.Buffer
	if err := png.Encode(&img, sheet); err != nil {
		return nil, err
	}
	manifest := fmt.Sprintf(`{"format_version":2,"header":{"name":"DevHub","description":"QR code","uuid":%q,"version":[1,0,0],"min_engine_version":[1,20,0]},"modules":[{"type":"resources","uuid":%q,"version":[1,0,0]}]}`, packUUID, moduleUUID)
	var zipped bytes.Buffer
	z := zip.NewWriter(&zipped)
	for name, data := range map[string][]byte{"manifest.json": []byte(manifest), "font/glyph_E9.png": img.Bytes()} {
		w, err := z.Create(name)
		if err != nil {
			return nil, err
		}
		if _, err := w.Write(data); err != nil {
			return nil, err
		}
	}
	if err := z.Close(); err != nil {
		return nil, err
	}
	return resource.Read(bytes.NewReader(zipped.Bytes()))
}

// anonymous is the NetherNet network with the player's NetherNet identity
// left out of the connection. With AuthenticationDisabled, gophertunnel would
// still compare that identity's key with the key of the login, and refuse a
// player whose two keys differ (an offline client, or a test one). The gate
// checks nobody: it only shows a message.
type anonymous struct{ minecraft.NetherNet }

func (n anonymous) Listen(address string) (minecraft.NetworkListener, error) {
	l, err := n.NetherNet.Listen(address)
	if err != nil {
		return nil, err
	}
	return anonymousListener{l}, nil
}

type anonymousListener struct{ minecraft.NetworkListener }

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
