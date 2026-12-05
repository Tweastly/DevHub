package main

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"encoding/base64"
	"encoding/binary"

	"log/slog"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"testing"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
)

// A player joins over NetherNet and gets the Disconnect, with the message, after its Login.
func TestAJoiningPlayerIsTurnedAwayWithTheMessage(t *testing.T) {
	log := slog.New(slog.NewTextHandler(testWriter{t}, nil))
	ready := make(chan string, 1)
	go func() {
		err := run(log, "127.0.0.1:0", "127.0.0.1:0", "127.0.0.1", filepath.Join(t.TempDir(), "k.pem"), ready)
		t.Errorf("run: %v", err)
	}()
	var addr string
	select {
	case addr = <-ready:
	case <-time.After(10 * time.Second):
		t.Fatal("not listening")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	ck, err := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	id, err := nethernet.SelfSignedIdentity(ck, "player")
	if err != nil {
		t.Fatal(err)
	}
	d := nethernet.Dialer{Identity: id}
	conn, err := d.DialContext(ctx, "http://"+addr, endpoint.NewClient())
	if err != nil {
		t.Fatalf("dial: %v", err)
	}
	defer conn.Close()

	// RequestNetworkSettings (protocol 2225), uncompressed.
	req := binary.AppendUvarint(nil, idRequestNetworkSettings)
	req = binary.BigEndian.AppendUint32(req, 2225)
	if _, err := conn.Write(batch(req)); err != nil {
		t.Fatal(err)
	}
	settings, err := conn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(settings, batch(networkSettings())) {
		t.Fatalf("settings: %x", settings)
	}
	// A stand-in Login, after the settings: "no compression" byte, then the batch.
	if _, err := conn.Write(append([]byte{0xff}, batch([]byte{0x01, 0, 0, 0, 0})...)); err != nil {
		t.Fatal(err)
	}
	got, err := conn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	want := append([]byte{0xff}, batch(disconnect(defaultMessage))...)
	if !bytes.Equal(got, want) {
		t.Fatalf("disconnect: %x", got)
	}
}

func TestTheMessageComesFromDevHubsHeader(t *testing.T) {
	msgs := &messages{m: map[string]entry{}}
	h := withMessage(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {}), msgs)
	r := httptest.NewRequest(http.MethodPost, "/v1/join/12345", nil)
	r.Header.Add("X-DevHub-Message", base64.StdEncoding.EncodeToString([]byte("Va sur dev.example.com/a/K7F3QZ")))
	r.Header.Add("X-DevHub-Message", base64.StdEncoding.EncodeToString([]byte("the player's own")))
	h.ServeHTTP(httptest.NewRecorder(), r)
	if got := msgs.take("12345"); got != "Va sur dev.example.com/a/K7F3QZ" {
		t.Fatalf("got %q", got)
	}
	if got := msgs.take("12345"); got != defaultMessage {
		t.Fatalf("taken once, got %q", got)
	}
}

// The packets as the game writes them (gophertunnel's encoding of protocol 2225).
func TestPacketBytes(t *testing.T) {
	if got := disconnect("hi"); !bytes.Equal(got, []byte{0x05, 110, 0x00, 0x02, 'h', 'i', 0x00}) {
		t.Fatalf("disconnect %x", got)
	}
	if got := networkSettings(); !bytes.Equal(got, []byte{0x8f, 0x01, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0}) {
		t.Fatalf("settings %x", got)
	}
}

type testWriter struct{ t *testing.T }

func (w testWriter) Write(b []byte) (int, error) { w.t.Log(string(b)); return len(b), nil }
