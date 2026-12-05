package main

import (
	"archive/zip"
	"bytes"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"regexp"
	"strings"
	"testing"

	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
)

func TestTheMessageComesFromDevHubsHeader(t *testing.T) {
	msgs := &messages{m: map[string]entry{}}
	h := withMessage(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {}), msgs)
	r := httptest.NewRequest(http.MethodPost, "/v1/join/12345", nil)
	r.Host = "play.example.com"
	r.Header.Add("X-DevHub-Message", base64.StdEncoding.EncodeToString([]byte("Va sur dev.example.com/a/K7F3QZ")))
	r.Header.Add("X-DevHub-Message", base64.StdEncoding.EncodeToString([]byte("the player's own")))
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, r)
	if rec.Header().Get("Connection") != "close" {
		t.Fatal("a join must close its connection: the next one goes through DevHub again")
	}
	if got, server := msgs.take("12345"); got != "Va sur dev.example.com/a/K7F3QZ" || server != "play.example.com:19132" {
		t.Fatalf("got %q, %q", got, server)
	}
	if got, _ := msgs.take("12345"); got != defaultMessage {
		t.Fatalf("taken once, got %q", got)
	}
}

type testWriter struct{ t *testing.T }

func (w testWriter) Write(b []byte) (int, error) { w.t.Log(string(b)); return len(b), nil }

// A message with a QR code as DevHub writes it (`Qr::glyphs`): a 3×3 code, two rows per line.
const qrMessage = "Serveur privé\nlien\n\nOu scanne ce QR code :\n\uE903\uE900\uE902\n\uE902\uE900\uE900"

func TestTheQRCodeIsReadFromTheMessage(t *testing.T) {
	rows := qrModules(qrMessage)
	want := [][]bool{{true, false, true}, {true, false, false}, {true, false, false}}
	if fmt.Sprint(rows) != fmt.Sprint(want) {
		t.Fatalf("%v", rows)
	}
	if got := formText(qrMessage); got != "Serveur privé\nlien\n\nOu scanne ce QR code :" {
		t.Fatalf("%q", got)
	}
}

// The pack the game downloads: the QR code texture and the form that shows it.
func TestTheQRPack(t *testing.T) {
	a, err := qrPack(qrMessage, "play.example.com:19132")
	if err != nil {
		t.Fatal(err)
	}
	b, _ := qrPack(qrMessage, "play.example.com:19132")
	if !a.HasTextures() || a.UUID() == b.UUID() {
		t.Fatal("each player needs a pack of its own")
	}
	data := make([]byte, a.Len())
	if _, err := a.ReadAt(data, 0); err != nil && err != io.EOF {
		t.Fatal(err)
	}
	z, err := zip.NewReader(bytes.NewReader(data), int64(len(data)))
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"textures/devhub/qr.png", "ui/server_form.json", "textures/devhub/logo.png", "textures/devhub/btn.json", "textures/devhub/card.png", "font/default8.png"} {
		if _, err := z.Open(name); err != nil {
			t.Fatalf("%s: %v", name, err)
		}
	}
	ui, err := packFiles.ReadFile("pack/ui/server_form.json")
	if err != nil || !json.Valid(ui) {
		t.Fatal("ui/server_form.json isn't JSON")
	}
	// Every image the form names is in the pack (a missing one shows as nothing).
	for _, m := range regexp.MustCompile(`textures/devhub/[a-z0-9_]+`).FindAllString(string(ui)+fmt.Sprint(formButtons("Serveur privé")), -1) {
		if _, err := z.Open(m + ".png"); err != nil {
			t.Fatalf("%s: %v", m, err)
		}
	}
	f, err := z.Open("texts/de_DE.lang")
	if err != nil {
		t.Fatal(err)
	}
	lang, _ := io.ReadAll(f)
	if !strings.Contains(string(lang), "devhub.link=") || !strings.Contains(string(lang), "devhub.step1=Ouvre ce lien") {
		t.Fatalf("%s", lang)
	}
	if _, err := qrPack("no QR code here", ""); err == nil {
		t.Fatal("a pack without a code")
	}
}

func TestTheDisconnectScreenKeepsOnlyTheText(t *testing.T) {
	msg := "Serveur privé\n\nlien\n\nOu scanne ce QR code :\n\n"
	if got := textOnly(msg); got != "Serveur privé\n\nlien" {
		t.Fatalf("%q", got)
	}
	if got := textOnly("sans QR"); got != "sans QR" {
		t.Fatalf("%q", got)
	}
}

func TestTheServerIsTheAddressThePlayerTyped(t *testing.T) {
	for host, want := range map[string]string{
		"play.example.com":       "play.example.com:19132",
		"play.example.com:19133": "play.example.com:19133",
		"203.0.113.7:19132":      "203.0.113.7:19132",
		"[2001:db8::1]:19132":    "[2001:db8::1]:19132",
		"":                       "",
		"a b:19132":              "",
		"play.example.com:99999": "",
	} {
		if got := serverOf(host); got != want {
			t.Errorf("%q: got %q, want %q", host, got, want)
		}
	}
}

func TestTheFirstButtonIsTheOneThatSendsBack(t *testing.T) {
	var r packet.ModalFormResponse
	if pressed(&r) != -1 {
		t.Fatal("closed is no button")
	}
	r.ResponseData = protocol.Option([]byte("0\n"))
	if pressed(&r) != 0 {
		t.Fatal("button 0")
	}
	r.ResponseData = protocol.Option([]byte("1"))
	if pressed(&r) != 1 {
		t.Fatal("button 1")
	}
}

// The form's own labels: the link in its box and the steps, in the message's language.
func TestTheFormTexts(t *testing.T) {
	fr := formLang("Serveur privé\n\nPour entrer, connecte-toi à DevHub sur :\ndev.example.com/a/K7F3QZ\n\nPuis reviens.\n\nOu scanne ce QR code :\n\uE903", "play.example.com:19132")
	if fr["devhub.transfer.server"] != "play.example.com:19132" {
		t.Fatalf("%v", fr)
	}
	if fr["devhub.link"] != "dev.example.com/a/K7F3QZ" || fr["devhub.step2"] != "Connecte-toi et ouvre l'accès" {
		t.Fatalf("%v", fr)
	}
	en := formLang("Private server\n\nTo join, sign in to DevHub at:\ndev.example.com/a/K7F3QZ", "")
	if en["devhub.step3"] != "Come back and join the server" || en["devhub.link"] != "dev.example.com/a/K7F3QZ" {
		t.Fatalf("%v", en)
	}
	both := formLang("Serveur privé / Private server\n\nx / y\ndev.example.com/a/K7F3QZ", "")
	if both["devhub.foot"] != "Protégé par DevHub / Protected by DevHub" {
		t.Fatalf("%v", both)
	}
	if b := formButtons("Serveur privé"); b[0]["image"].(map[string]any)["data"] != "textures/devhub/btn" {
		t.Fatalf("the first button is DevHub's orange one: %v", b)
	}
}

// The title is bold through a shifted second copy in the form (a glyph page of bold letters
// was drawn far too large by the game).
func TestTheTitleIsBoldInTheForm(t *testing.T) {
	ui, err := packFiles.ReadFile("pack/ui/server_form.json")
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{`"devhub_title_bold"`, `"devhub_t_title_bold"`} {
		if !strings.Contains(string(ui), name) {
			t.Fatalf("%s missing", name)
		}
	}
	if strings.Contains(string(ui), "glyph_E8") {
		t.Fatal("no bold glyph page")
	}
}
