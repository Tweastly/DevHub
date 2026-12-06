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
	log := slog.New(slog.NewTextHandler(newTestWriter(t), nil))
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
	// In the world: the message comes in a form; once it is closed, the player is sent
	// back to the menu.
	_ = conn.SetReadDeadline(time.Now().Add(20 * time.Second))
	sawForm, hud, faded := false, false, false
	for {
		pk, err := conn.ReadPacket()
		if err != nil {
			if !sawForm {
				t.Fatalf("no form before the end: %v", err)
			}
			// The form showed the message: the player goes back to the menu, without the
			// game's disconnection screen and its text.
			if strings.Contains(err.Error(), "Serveur privé") {
				t.Fatalf("the disconnection screen is shown again: %v", err)
			}
			t.Logf("end: %v", err)
			return
		}
		switch pk := pk.(type) {
		case *packet.SetHud:
			if pk.Visibility == packet.HudVisibilityHide && len(pk.Elements) > packet.HudElementHotBar {
				hud = true
			}
		case *packet.CameraInstruction:
			if f, ok := pk.Fade.Value(); ok {
				if _, timed := f.TimeData.Value(); timed {
					faded = true
				}
			}
		}
		if f, ok := pk.(*packet.ModalFormRequest); ok && !sawForm {
			if !hud || !faded {
				t.Fatalf("the world shows behind the form (HUD hidden %v, fade %v)", hud, faded)
			}
			var form struct{ Title, Content string }
			if err := json.Unmarshal(f.FormData, &form); err != nil {
				t.Fatal(err)
			}
			if form.Title+"\n"+form.Content != tr("devhub.title")+"\n"+strings.SplitN(formText(qrMessage), "\n", 2)[1] {
				t.Fatalf("form: %q / %q", form.Title, form.Content)
			}
			sawForm = true
			_ = conn.WritePacket(&packet.ModalFormResponse{FormID: f.FormID, CancelReason: protocol.Option(uint8(packet.ModalFormCancelReasonUserClosed))})
		}
	}
}
