package main

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"log/slog"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/sandertv/gophertunnel/minecraft"
)

// A client that speaks the whole game protocol (gophertunnel, as the game does) reads the
// gate's packets and shows the message: an unknown compression algorithm, for instance,
// would end the join with no message at all.
func TestAGameClientShowsTheMessage(t *testing.T) {
	log := slog.New(slog.NewTextHandler(testWriter{t}, nil))
	ready := make(chan string, 1)
	go func() {
		_ = run(log, "127.0.0.1:0", "127.0.0.1:0", "127.0.0.1", filepath.Join(t.TempDir(), "k.pem"), ready)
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
	network := minecraft.NetherNet{Signaling: endpoint.NewClient(), Dialer: nethernet.Dialer{Identity: id}}
	conn, err := minecraft.Dialer{}.DialContextNetwork(ctx, network, "http://"+addr)
	if err == nil {
		conn.Close()
		t.Fatal("joined: the gate let the player in")
	}
	if !strings.Contains(err.Error(), defaultMessage) {
		t.Fatalf("the message isn't shown: %v", err)
	}
}
