package main

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"encoding/json"
	"log/slog"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/df-mc/go-nethernet"
	"github.com/df-mc/go-nethernet/endpoint"
	"github.com/sandertv/gophertunnel/minecraft"
	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

// A client that speaks the whole game protocol (gophertunnel, as the game does) reads the
// gate's packets and shows the message: an unknown compression algorithm, for instance,
// would end the join with no message at all.
func TestAGameClientShowsTheMessage(t *testing.T) {
	unknownMessage = qrMessage
	defer func() { unknownMessage = defaultMessage }()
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
	if err != nil {
		t.Fatalf("the player doesn't reach the world: %v", err)
	}
	defer conn.Close()
	packs := conn.ResourcePacks()
	if len(packs) != 1 || !packs[0].HasTextures() {
		t.Fatalf("the font pack didn't reach the player: %v", packs)
	}
	if err := conn.DoSpawn(); err != nil {
		t.Fatalf("spawn: %v", err)
	}
	// In the world: the message comes in a form, then, once it is closed, on the
	// disconnect screen.
	_ = conn.SetReadDeadline(time.Now().Add(20 * time.Second))
	sawForm := false
	for {
		pk, err := conn.ReadPacket()
		if err != nil {
			if !sawForm {
				t.Fatalf("no form before the end: %v", err)
			}
			if !strings.Contains(err.Error(), "Serveur privé\nlien") || strings.ContainsFunc(err.Error(), isQRGlyph) {
				t.Fatalf("the message isn't shown: %v", err)
			}
			return
		}
		if f, ok := pk.(*packet.ModalFormRequest); ok && !sawForm {
			var form struct{ Title, Content string }
			if err := json.Unmarshal(f.FormData, &form); err != nil {
				t.Fatal(err)
			}
			if form.Title+"\n"+form.Content != bold("Serveur privé")+"\n"+strings.SplitN(formText(qrMessage), "\n", 2)[1] {
				t.Fatalf("form: %q / %q", form.Title, form.Content)
			}
			sawForm = true
			_ = conn.WritePacket(&packet.ModalFormResponse{FormID: f.FormID, CancelReason: protocol.Option(uint8(packet.ModalFormCancelReasonUserClosed))})
		}
	}
}
