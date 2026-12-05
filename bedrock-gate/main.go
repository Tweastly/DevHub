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
// The game protocol is the bare minimum: answer RequestNetworkSettings with
// NetworkSettings (flate, above 65535 bytes: never used), wait for the next batch (the Login), and send a
// Disconnect with the message. NetherNet needs no Minecraft encryption (DTLS already
// encrypts the channel), so nothing about the player's account is checked or kept.
package main

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"encoding/base64"
	"encoding/binary"
	"encoding/pem"
	"errors"
	"flag"
	"fmt"
	"log/slog"
	"math"
	"net"
	"net/http"
	"os"
	"strings"
	"sync"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/pion/ice/v4"
	"github.com/pion/logging"
	"github.com/pion/webrtc/v4"
)

const (
	idDisconnect             = 0x05
	idNetworkSettings        = 0x8f
	idRequestNetworkSettings = 0xc1
	disconnectReasonKicked   = 55
	compressionFlate         = 0
	// Every batch of ours is below it, so none is compressed: each starts with 0xff.
	compressionThreshold = 0xffff
	defaultMessage       = "Serveur privé\nConnecte-toi à DevHub pour entrer." // plain: the screen shows § codes as they are
	messageTTL           = 2 * time.Minute
	maxMessage           = 2048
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

	l, err := nethernet.ListenConfig{
		Log: log,
		API: api,
		IssueServerIdentity: func(context.Context) (*nethernet.Identity, error) {
			return nethernet.ServerIdentity(key, "self")
		},
	}.Listen(handler)
	if err != nil {
		return fmt.Errorf("listen NetherNet: %w", err)
	}
	if ready != nil {
		ready <- tcp.Addr().String()
	}
	for {
		c, err := l.Accept()
		if err != nil {
			return fmt.Errorf("accept: %w", err)
		}
		conn := c.(*nethernet.Conn)
		id := ""
		if a, ok := conn.RemoteAddr().(*nethernet.Addr); ok {
			id = a.NetworkID
		}
		log.Info("joueur connecté", "networkID", id, "addr", conn.RemoteAddr())
		go turnAway(log.With("networkID", id), conn, msgs.take(id))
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

// turnAway speaks just enough of the game to show the message on its disconnect screen.
func turnAway(log *slog.Logger, conn *nethernet.Conn, message string) {
	defer conn.Close()
	read := func() ([]byte, error) {
		done := make(chan struct{})
		var pk []byte
		var err error
		go func() { pk, err = conn.ReadPacket(); close(done) }()
		select {
		case <-done:
			return pk, err
		case <-time.After(15 * time.Second):
			return nil, errors.New("timeout")
		}
	}
	first, err := read()
	if err != nil {
		log.Warn("premier paquet non reçu", "err", err)
		return
	}
	if !isRequestNetworkSettings(first) {
		// Not the start of a join: say it anyway, as it would come after the settings.
		log.Warn("premier paquet inattendu", "octets", len(first))
		_, _ = conn.Write(append([]byte{0xff}, batch(disconnect(message))...))
		time.Sleep(time.Second)
		return
	}
	if _, err := conn.Write(batch(networkSettings())); err != nil {
		log.Warn("NetworkSettings non envoyé", "err", err)
		return
	}
	if _, err := read(); err != nil { // the Login: not looked at
		log.Warn("Login non reçu", "err", err)
		return
	}
	if _, err := conn.Write(append([]byte{0xff}, batch(disconnect(message))...)); err != nil {
		log.Warn("message non envoyé", "err", err)
		return
	}
	log.Info("joueur renvoyé avec le message")
	time.Sleep(time.Second) // let it reach the player before closing
}

func isRequestNetworkSettings(b []byte) bool {
	l, n := binary.Uvarint(b)
	if n <= 0 || uint64(len(b)-n) < l || l == 0 {
		return false
	}
	id, m := binary.Uvarint(b[n:])
	return m > 0 && id&0x3ff == idRequestNetworkSettings
}

// batch frames one packet: its length, then the packet.
func batch(pk []byte) []byte {
	return append(binary.AppendUvarint(nil, uint64(len(pk))), pk...)
}

func networkSettings() []byte {
	b := binary.AppendUvarint(nil, idNetworkSettings)
	// "No compression" (0xffff) isn't an algorithm the game knows: flate, never used.
	b = binary.LittleEndian.AppendUint16(b, compressionThreshold)
	b = binary.LittleEndian.AppendUint16(b, compressionFlate)
	b = append(b, 0, 0) // client throttle: off, threshold 0
	return binary.LittleEndian.AppendUint32(b, math.Float32bits(0))
}

func disconnect(message string) []byte {
	b := binary.AppendUvarint(nil, idDisconnect)
	b = binary.AppendVarint(b, disconnectReasonKicked)
	b = binary.AppendUvarint(b, 0) // the screen is shown, with the message
	b = appendString(b, message)
	return appendString(b, "") // filtered message: the same
}

func appendString(b []byte, s string) []byte {
	return append(binary.AppendUvarint(b, uint64(len(s))), s...)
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
