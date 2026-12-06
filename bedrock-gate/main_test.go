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
	"sync"
	"testing"

	"image/png"

	"github.com/sandertv/gophertunnel/minecraft/protocol"
	"github.com/sandertv/gophertunnel/minecraft/protocol/login"
	"github.com/sandertv/gophertunnel/minecraft/protocol/packet"
	"github.com/sandertv/gophertunnel/minecraft/resource"
)

func TestTheMessageComesFromDevHubsHeader(t *testing.T) {
	signalLog = nil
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
	if e := msgs.take("12345"); e.text != "Va sur dev.example.com/a/K7F3QZ" || e.server != "play.example.com:19132" || e.token != "" {
		t.Fatalf("got %+v", e)
	}
	if e := msgs.take("12345"); e.text != defaultMessage {
		t.Fatalf("taken once, got %q", e.text)
	}
}

// testWriter writes the gate's log in the test's, until the test ends: the gate keeps
// running in the background, and a log after the end makes the test binary panic.
type testWriter struct {
	t     *testing.T
	mu    *sync.Mutex
	ended *bool
}

func newTestWriter(t *testing.T) testWriter {
	w := testWriter{t, new(sync.Mutex), new(bool)}
	t.Cleanup(func() {
		w.mu.Lock()
		*w.ended = true
		w.mu.Unlock()
	})
	return w
}

func (w testWriter) Write(b []byte) (int, error) {
	w.mu.Lock()
	defer w.mu.Unlock()
	if !*w.ended {
		w.t.Log(string(b))
	}
	return len(b), nil
}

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

// linkMessage is a refusal with a link of DevHub's (`/a/<code>`) and its QR code.
const linkMessage = "Serveur privé\n\nPour entrer, connecte-toi à DevHub sur :\ndev.example.com/a/K7F3QZ\n\nOu scanne ce QR code :\n\uE903\uE900\uE902\n\uE902\uE900\uE900"

// The pack the game downloads: the same for every player (downloaded once, kept by the game),
// the player's own QR code, link and address coming as pictures DevHub serves.
func TestTheGatePack(t *testing.T) {
	a, err := gatePack(true)
	if err != nil {
		t.Fatal(err)
	}
	b, _ := gatePack(true)
	en, _ := gatePack(false)
	if !a.HasTextures() || a.UUID() != b.UUID() || a.Version() != b.Version() {
		t.Fatal("a new pack for each player: the game keeps them all")
	}
	if a.UUID() == en.UUID() {
		t.Fatal("the French and English packs share a UUID")
	}
	data := make([]byte, a.Len())
	if _, err := a.ReadAt(data, 0); err != nil && err != io.EOF {
		t.Fatal(err)
	}
	z, err := zip.NewReader(bytes.NewReader(data), int64(len(data)))
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"ui/server_form.json", "textures/devhub/logo.png", "textures/devhub/btn.json", "textures/devhub/card.png", "textures/devhub/t/title.png", "textures/devhub/t/button_open.png"} {
		if _, err := z.Open(name); err != nil {
			t.Fatalf("%s: %v", name, err)
		}
	}
	if _, err := z.Open("textures/devhub/qr.png"); err == nil {
		t.Fatal("a QR code in the pack")
	}
	f, err := z.Open("ui/server_form.json")
	if err != nil {
		t.Fatal(err)
	}
	ui, _ := io.ReadAll(f)
	if !json.Valid(ui) {
		t.Fatal("ui/server_form.json isn't JSON")
	}
	// Every image the form names is in the pack (a missing one shows as nothing).
	for _, m := range regexp.MustCompile(`textures/devhub/[a-z0-9_/]+`).FindAllString(string(ui)+fmt.Sprint(formButtons("Serveur privé", false), formButtons(qrMessage, false), formButtons(linkMessage, true)), -1) {
		if strings.HasSuffix(m, "/") {
			// A texture named in the game from the form's text (`readsAt`): its images.
			m += "100"
		}
		if _, err := z.Open(m + ".png"); err != nil {
			t.Fatalf("%s: %v", m, err)
		}
	}
	// Waiting, the button's text comes back in the game after the spinner (3 s), without the
	// form closed and sent again: the same image as « J'ai ouvert l'accès ».
	read := func(name string) []byte {
		f, err := z.Open(name)
		if err != nil {
			t.Fatal(err)
		}
		b, _ := io.ReadAll(f)
		return b
	}
	if !bytes.Equal(read("textures/devhub/t/button_wait.png"), read("textures/devhub/t/button_open.png")) {
		t.Fatal("waiting, the button's text isn't « J'ai ouvert l'accès »")
	}
	for _, want := range []string{
		`"alpha": "@server_form.devhub_spin_hold"`, `"alpha": "@server_form.devhub_label_hold"`, "(not (#form_button_text = 'textures/devhub/t/button_wait'))",
		// The QR code and the link from the form's carrying buttons, which never show.
		"@server_form.devhub_carried_qr", "@server_form.devhub_carried_link", "@server_form.devhub_carried_addr", "(#form_button_text = 'devhub:qr')", "#form_button_texture_file_system", "(#texture = 'loading')",
		// The countdown under the QR code, and its carrying button never shown as a button.
		"@server_form.devhub_carried_timer", "(#form_button_text = 'devhub:timer')", "devhub_cd_strip", `"anim_type": "offset"`, `"clips_children": true`,
		// While a picture downloads: a spinner on the card, « Chargement… » for the link.
		"textures/devhub/t/loading", `"source_control_name": "picture"`,
	} {
		if !strings.Contains(string(ui), want) {
			t.Fatalf("the form has no %s", want)
		}
	}
	// The game ignores `collection_index` outside a factory: every picture was the first
	// button's (tried). The pictures come from the buttons' factory instead.
	for _, unwanted := range []string{"collection_index", "devhub_carrier\""} {
		if strings.Contains(string(ui), unwanted) {
			t.Fatalf("the form has %s", unwanted)
		}
	}
	// Each game reads the texts in its language: French for French, English otherwise.
	for file, want := range map[string]string{"texts/fr_FR.lang": "devhub.title=Serveur privé", "texts/fr_CA.lang": "devhub.step1=Ouvre ce lien", "texts/en_US.lang": "devhub.title=Private server", "texts/de_DE.lang": "devhub.close=Close"} {
		f, err := z.Open(file)
		if err != nil {
			t.Fatal(err)
		}
		lang, _ := io.ReadAll(f)
		if !strings.Contains(string(lang), want) || strings.Contains(string(lang), "K7F3QZ") {
			t.Fatalf("%s: %s", file, lang)
		}
	}
}

// The player's own pictures: the form's buttons carry them after its two buttons, from
// DevHub's link, and the transfer screen carries the address the player typed.
func TestThePlayersPicturesComeFromDevHub(t *testing.T) {
	b := formButtons(linkMessage, false)
	if len(b) != 4 || b[0]["text"] != buttonText("open") || b[1]["text"] != buttonText("close") {
		t.Fatalf("buttons: %v", b)
	}
	for i, want := range map[int]string{2: "https://dev.example.com/a/K7F3QZ/b/qr.png", 3: "https://dev.example.com/a/K7F3QZ/b/link.png"} {
		img, _ := b[i]["image"].(map[string]any)
		if img["type"] != "url" || img["data"] != want || !strings.HasPrefix(fmt.Sprint(b[i]["text"]), "devhub:") {
			t.Fatalf("button %d: %v", i, b[i])
		}
	}
	var form struct {
		Type, Title string
		Buttons     []map[string]any
	}
	if err := json.Unmarshal(transferForm(linkMessage, "play.example.com:19132"), &form); err != nil {
		t.Fatal(err)
	}
	if form.Type != "form" || form.Title != "devhub.transfer.title" || len(form.Buttons) != 1 {
		t.Fatalf("transfer screen: %+v", form)
	}
	if img, _ := form.Buttons[0]["image"].(map[string]any); img["data"] != "https://dev.example.com/a/K7F3QZ/b/addr.png?h=play.example.com%3A19132" {
		t.Fatalf("transfer screen's address: %v", form.Buttons[0])
	}
	// Without a link of DevHub's, nothing to download.
	if len(formButtons(qrMessage, false)) != 2 {
		t.Fatal("pictures without a link")
	}
	// Drawn as wide as the pack's box, whatever the text.
	for kind, u := range map[string]int{"link": pictures["devhub.link"].width, "addr": pictures["devhub.transfer.server"].width} {
		for _, text := range []string{"a", "dev.example.com/a/K7F3QZ", strings.Repeat("very-long-address.", 8)} {
			data, err := picture(kind, text)
			if err != nil {
				t.Fatal(err)
			}
			img, err := png.Decode(bytes.NewReader(data))
			if err != nil || img.Bounds().Dx() != u*textScale {
				t.Fatalf("%s %q: %v %v", kind, text, img.Bounds(), err)
			}
		}
	}
	if _, err := picture("other", "x"); err == nil {
		t.Fatal("a picture of any kind")
	}
}

// The pack never changes the game's font (it would stay the game's font on the game server
// after the switch): every text of the gate's screens is an image, drawn in the player's
// language.
func TestThePortalTextsAreImagesInThePlayersLanguage(t *testing.T) {
	fr, err := gatePack(true)
	if err != nil {
		t.Fatal(err)
	}
	en, _ := gatePack(false)
	ff, ef := packContents(t, fr), packContents(t, en)
	for name := range ff {
		if strings.HasPrefix(name, "font/") {
			t.Fatalf("the pack changes the game's font (%s)", name)
		}
	}
	var ui any
	if err := json.Unmarshal(ff["ui/server_form.json"], &ui); err != nil {
		t.Fatal(err)
	}
	var labels []string
	var walk func(v any)
	walk = func(v any) {
		switch v := v.(type) {
		case map[string]any:
			if v["type"] == "label" {
				labels = append(labels, fmt.Sprint(v["text"]))
			}
			for _, c := range v {
				walk(c)
			}
		case []any:
			for _, c := range v {
				walk(c)
			}
		}
	}
	walk(ui)
	if len(labels) > 0 {
		t.Fatalf("labels left in the game's font: %v", labels)
	}
	for _, name := range []string{"textures/devhub/t/title.png", "textures/devhub/t/intro.png", "textures/devhub/t/button_close.png", "textures/devhub/t/t_title.png"} {
		if len(ff[name]) == 0 || len(ef[name]) == 0 {
			t.Fatalf("%s missing", name)
		}
		if bytes.Equal(ff[name], ef[name]) {
			t.Fatalf("%s is the same in French and in English", name)
		}
	}
	// The intro wraps in its column; the title is one line, twice as big.
	img, err := png.Decode(bytes.NewReader(ff["textures/devhub/t/intro.png"]))
	if err != nil {
		t.Fatal(err)
	}
	if w := img.Bounds().Dx() / textScale; w > wrapWidth["devhub_intro"] {
		t.Fatalf("the intro is %d units wide", w)
	}
	// Of a player's two packs, the game's language keeps one.
	h := &packHook{}
	for lang, want := range map[string]string{"fr_FR": "DevHub fr", "fr_CA": "DevHub fr", "en_US": "DevHub en", "de_DE": "DevHub en"} {
		got := h.fetch(login.IdentityData{}, login.ClientData{LanguageCode: lang}, []*resource.Pack{fr, en})
		if len(got) != 1 || got[0].Description() != want {
			t.Fatalf("%s: %d packs", lang, len(got))
		}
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

// The pack's texts, in French and in English, and the link read from the message.
func TestTheFormTexts(t *testing.T) {
	msg := "Serveur privé\n\nPour entrer, connecte-toi à DevHub sur :\ndev.example.com/a/K7F3QZ\n\nPuis reviens.\n\nOu scanne ce QR code :\n\uE903"
	fr := formLang(msg, "play.example.com:19132", true)
	if fr["devhub.transfer.server"] != "play.example.com:19132" {
		t.Fatalf("%v", fr)
	}
	if fr["devhub.link"] != "dev.example.com/a/K7F3QZ" || fr["devhub.step2"] != "Connecte-toi et ouvre l'accès" || fr["devhub.title"] != "Serveur privé" {
		t.Fatalf("%v", fr)
	}
	en := formLang(msg, "", false)
	if en["devhub.step3"] != "Come back and join the server" || en["devhub.link"] != "dev.example.com/a/K7F3QZ" || en["devhub.open"] != "I've opened access" {
		t.Fatalf("%v", en)
	}
	if b := formButtons(msg, true); b[0]["text"] != "textures/devhub/t/button_wait" || b[1]["text"] != "textures/devhub/t/button_close" {
		t.Fatalf("waiting for the access, the first button shows the spinner: %v", b)
	}
	if b := formButtons(msg, false); b[0]["text"] != "textures/devhub/t/button_open" || b[1]["text"] != "textures/devhub/t/button_close" {
		t.Fatalf("with the pack, the buttons are the pack's images of their texts: %v", b)
	}
	if b := formButtons("Private server", false); b[0]["text"] != "I've opened access" {
		t.Fatalf("without the pack, plain text: %v", b)
	}
	if b := formButtons("Serveur privé", false); b[0]["image"].(map[string]any)["data"] != "textures/devhub/btn" {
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

// The form opens and leaves without the game's sliding animation.
func TestTheFormHasNoAnimation(t *testing.T) {
	ui, _ := packFiles.ReadFile("pack/ui/server_form.json")
	var d map[string]json.RawMessage
	if err := json.Unmarshal(ui, &d); err != nil {
		t.Fatal(err)
	}
	if got := string(d["third_party_server_screen@common.base_screen"]); !strings.Contains(got, `"$screen_animations": []`) {
		t.Fatalf("%s", got)
	}
}

// The countdown under the QR code reads the right time all along, in the game itself: the
// pack moves the player's picture one frame each second behind a one-frame window, and the
// picture for r seconds left reads r, r-1… then 0:00.
func TestTheCountdownUnderTheQRCode(t *testing.T) {
	for _, period := range []int{10, 75, 605} {
		ui := map[string]any{}
		files := map[string][]byte{}
		item, err := countdown(formLang("", "", true), files, ui, period)
		if err != nil {
			t.Fatal(err)
		}
		if files["textures/devhub/t/renew.png"] == nil {
			t.Fatal("no « Nouveau code dans »")
		}
		fw, fh, cols, rows, err := timerGrid(period)
		if err != nil {
			t.Fatal(err)
		}
		// The frame the chain shows at time at.
		frame := func(at float64) int {
			for k := 0; ; k++ {
				a, ok := ui[fmt.Sprintf("devhub_cd_%d", k)].(map[string]any)
				if !ok {
					t.Fatalf("no animation %d", k)
				}
				d := a["duration"].(float64)
				if _, more := a["next"]; at < d || !more {
					to := a["to"].([]any)
					return -to[0].(int)/fw + -to[1].(int)/fh*cols
				}
				at -= d
			}
		}
		for s := 0; s <= period+3; s++ {
			if got := frame(float64(s) + 0.5); got != min(s, period) {
				t.Fatalf("%d s, after %d s: frame %d", period, s, got)
			}
		}
		js, _ := json.Marshal(item)
		if !strings.Contains(string(js), fmt.Sprintf(`"size":[%d,%d]`, cols*fw, rows*fh)) {
			t.Fatalf("the strip isn't the picture's size: %s", js)
		}
		cell := func(r, k int) []byte {
			data, err := timerPicture(r, period)
			if err != nil {
				t.Fatal(err)
			}
			img, err := png.Decode(bytes.NewReader(data))
			if err != nil {
				t.Fatal(err)
			}
			if img.Bounds().Dx() != cols*fw*textScale || img.Bounds().Dy() != rows*fh*textScale || img.Bounds().Dx() > 4096 {
				t.Fatalf("picture %v", img.Bounds())
			}
			var out []byte
			x0, y0 := k%cols*fw*textScale, k/cols*fh*textScale
			for y := y0; y < y0+fh*textScale; y++ {
				for x := x0; x < x0+fw*textScale; x++ {
					_, _, _, a := img.At(x, y).RGBA()
					out = append(out, byte(a>>8))
				}
			}
			return out
		}
		timerPictures = sync.Map{}
		r := period / 2
		if bytes.Equal(cell(r, 0), cell(r, 1)) {
			t.Fatal("two seconds read the same")
		}
		for k := 0; k < period; k++ {
			if !bytes.Equal(cell(r, k), cell(r+1, k+1)) {
				t.Fatalf("%d s: frame %d of %d s left isn't frame %d of %d s left", period, k, r, k+1, r+1)
			}
		}
		if !bytes.Equal(cell(r, r), cell(r, period)) || !bytes.Equal(cell(0, 0), cell(r, r)) {
			t.Fatal("after the end, not 0:00")
		}
		timerPictures = sync.Map{}
	}
}
