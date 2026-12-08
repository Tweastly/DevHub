package main

import (
	"bufio"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// frontDevHub answers the front's control lines like DevHub (front.rs), for one secret.
func frontDevHub(t *testing.T, answer func(verb, rest string) string) string {
	t.Helper()
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { l.Close() })
	go func() {
		for {
			c, err := l.Accept()
			if err != nil {
				return
			}
			line, _ := bufio.NewReader(c).ReadString('\n')
			f := strings.SplitN(strings.TrimSpace(line), " ", 3)
			reply := "ERR"
			if len(f) == 3 && f[0] == "front-secret-0123456789" {
				reply = answer(f[1], f[2])
			}
			_, _ = c.Write([]byte(reply + "\n"))
			c.Close()
		}
	}()
	return l.Addr().String()
}

func inFrontMode(t *testing.T, addr string) {
	oldS, oldU, oldC := frontSecret, frontUpstream, control
	frontSecret, frontUpstream, control = "front-secret-0123456789", "bedrock:19132", addr
	t.Cleanup(func() { frontSecret, frontUpstream, control = oldS, oldU, oldC })
	frontOpen.Lock()
	frontOpen.m = map[string]int64{}
	frontOpen.Unlock()
}

func TestTheFrontAsksDevHubByAddress(t *testing.T) {
	end := time.Now().Add(time.Hour).Unix()
	var seen []string
	addr := frontDevHub(t, func(verb, rest string) string {
		seen = append(seen, verb+" "+rest)
		switch verb {
		case "CHECK":
			if rest == "203.0.113.9" {
				return "OPEN " + itoa(end)
			}
			return "CLOSED dev.example.com:19141"
		case "LOGOUT":
			return "OK"
		case "MESSAGE":
			return "MESSAGE 42 " + "U2VydmV1ciBwcml2w6k="
		case "FRESH":
			return "MESSAGE 0 " + "Tm91dmVhdQ=="
		}
		return "ERR"
	})
	inFrontMode(t, addr)
	up, open, err := check("203.0.113.9")
	if err != nil || !open || up != "bedrock:19132" {
		t.Fatalf("open address: %q %v %v", up, open, err)
	}
	// Refused: the game server is still named, for the gate's world (probe).
	up, open, err = check("203.0.113.10")
	if err != nil || open || up != "bedrock:19132" {
		t.Fatalf("closed address: %q %v %v", up, open, err)
	}
	if _, open, _ := ask("LOGOUT", "203.0.113.9 K7F3QZ"); open {
		t.Fatal("LOGOUT answers closed")
	}
	m, age, err := frontMessage("MESSAGE", "203.0.113.9")
	if err != nil || m != "Serveur privé" || age != 42*time.Second {
		t.Fatalf("message: %q %v %v", m, age, err)
	}
	if m, err := renewMessage("203.0.113.9"); err != nil || m != "Nouveau" {
		t.Fatalf("fresh: %q %v", m, err)
	}
	want := []string{"CHECK 203.0.113.9", "CHECK 203.0.113.10", "LOGOUT 203.0.113.9 K7F3QZ", "MESSAGE 203.0.113.9", "FRESH 203.0.113.9"}
	if strings.Join(seen, "|") != strings.Join(want, "|") {
		t.Fatalf("lines: %v", seen)
	}
}

func TestOpenAddressesStillComeInWhileDevHubIsDown(t *testing.T) {
	inFrontMode(t, "127.0.0.1:1")
	now := time.Unix(1000, 0)
	down := errors.New("down")
	if _, open, _ := frontVerdict("a", "OPEN 2000", nil, now); !open {
		t.Fatal("open")
	}
	if _, open, _ := frontVerdict("a", "", down, time.Unix(1500, 0)); !open {
		t.Fatal("an open address stays open while DevHub is down")
	}
	if _, open, _ := frontVerdict("b", "", down, time.Unix(1500, 0)); open {
		t.Fatal("no other address comes in")
	}
	if _, open, _ := frontVerdict("a", "", down, time.Unix(2000, 0)); open {
		t.Fatal("not after the access's end")
	}
	frontVerdict("a", "OPEN 3000", nil, now)
	frontVerdict("a", "CLOSED dev.example.com:19141", nil, now)
	if _, open, _ := frontVerdict("a", "", down, now); open {
		t.Fatal("closed by DevHub: forgotten")
	}
}

func TestRakNetPingsAreToldFromWebRTC(t *testing.T) {
	ping := append([]byte{0x01, 0, 0, 0, 0, 0, 0, 0, 1}, rakNetMagic...)
	ping = append(ping, make([]byte, 8)...)
	if !isRakNetPing(ping) {
		t.Fatal("RakNet ping")
	}
	// A STUN binding success response also starts with 0x01.
	stun := []byte{0x01, 0x01, 0x00, 0x0c, 0x21, 0x12, 0xa4, 0x42}
	stun = append(stun, make([]byte, 30)...)
	if isRakNetPing(stun) {
		t.Fatal("STUN taken for a ping")
	}
}

func TestTheFrontNotesDevHubsMessageForAJoin(t *testing.T) {
	addr := frontDevHub(t, func(verb, rest string) string {
		if verb == "MESSAGE" && rest == "198.51.100.4" {
			return "MESSAGE 5 U2VydmV1ciBwcml2w6k="
		}
		return "ERR"
	})
	inFrontMode(t, addr)
	msgs := &messages{m: map[string]entry{}}
	r := httptest.NewRequest("POST", "/v1/join/1234", nil)
	r.RemoteAddr = "198.51.100.4:50000"
	r.Host = "play.example.com:19132"
	frontJoin(r, msgs)
	e := msgs.take("1234")
	if e.text != "Serveur privé" || e.token != "198.51.100.4" || e.server != "play.example.com:19132" {
		t.Fatalf("entry: %+v", e)
	}
	// DevHub down: the plain message, the address still asked about (its access may be kept).
	inFrontMode(t, "127.0.0.1:1")
	frontJoin(r, msgs)
	if e := msgs.take("1234"); e.text != unknownMessage || e.token != "198.51.100.4" {
		t.Fatalf("entry without DevHub: %+v", e)
	}
}

func itoa(n int64) string { return strconv.FormatInt(n, 10) }

// In the game's project, the gate asks DevHub about the player's address: refused, the form
// (DevHub's message); opened meanwhile, into the game server in the same connection.
func TestARefusedPlayerEntersThroughTheFrontOnceOpen(t *testing.T) {
	game, seen := fakeGame(t)
	var mu sync.Mutex
	open := false
	addr := frontDevHub(t, func(verb, rest string) string {
		mu.Lock()
		defer mu.Unlock()
		switch verb {
		case "CHECK":
			if open {
				return "OPEN " + itoa(time.Now().Add(time.Hour).Unix())
			}
			return "CLOSED dev.example.com:19141"
		case "MESSAGE":
			return "MESSAGE 0 " + base64.StdEncoding.EncodeToString([]byte(qrMessage))
		}
		return "ERR"
	})
	gate := startGate(t)
	inFrontMode(t, addr)
	frontUpstream = game
	// The server list's request goes to the game server.
	res, err := http.Get("http://" + gate + "/v1/join")
	if err != nil || res.StatusCode == http.StatusBadGateway {
		t.Fatalf("server list: %v %v", res, err)
	}
	res.Body.Close()
	conn := frontPlayer(t, gate)
	<-seen // the probe
	var formID uint32
	readUntil(t, conn, "the form", func(pk packet.Packet) bool {
		f, ok := pk.(*packet.ModalFormRequest)
		if ok {
			formID = f.FormID
		}
		return ok
	})
	mu.Lock()
	open = true
	mu.Unlock()
	closed := false
	readUntil(t, conn, "the game server's message", func(pk packet.Packet) bool {
		switch pk := pk.(type) {
		case *packet.ClientBoundCloseForm:
			if !closed {
				closed = true
				_ = conn.WritePacket(&packet.ModalFormResponse{FormID: formID, CancelReason: protocol.Option[uint8](packet.ModalFormCancelReasonUserClosed)})
			}
		case *packet.Transfer:
			t.Fatal("the player is transferred")
		case *packet.Text:
			return pk.Message == "bienvenue sur le jeu"
		}
		return false
	})
	select {
	case j := <-seen:
		if j.name != "Steve" || !j.spawned {
			t.Fatalf("the game server got %+v", j)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("the game server saw nobody")
	}
}

// frontPlayer joins the front as the game does: no header, DevHub isn't on the way.
func frontPlayer(t *testing.T, gate string) *minecraft.Conn {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	ck, _ := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	id, err := nethernet.SelfSignedIdentity(ck, "Steve")
	if err != nil {
		t.Fatal(err)
	}
	network := minecraft.NetherNet{Signaling: endpoint.ClientConfig{}.New(), Dialer: nethernet.Dialer{Identity: id}}
	conn, err := minecraft.Dialer{
		IdentityData:        login.IdentityData{DisplayName: "Steve", XUID: "2535400000000001"},
		ClientData:          login.ClientData{SelfSignedID: deviceID},
		KeepXBLIdentityData: true,
	}.DialContextNetwork(ctx, network, "http://"+gate)
	if err != nil {
		t.Fatalf("the player doesn't reach the front: %v", err)
	}
	t.Cleanup(func() { _ = conn.Close() })
	if err := conn.DoSpawnContext(ctx); err != nil {
		t.Fatalf("spawn: %v", err)
	}
	return conn
}
