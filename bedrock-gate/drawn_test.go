package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"image/png"
	"io"
	"math/rand"
	"regexp"
	"strconv"
	"strings"
	"testing"
)

// glyphMessage is DevHub's message with this link and QR code (U+E900–E903, two rows of
// modules per line).
func glyphMessage(link string, rows [][]bool) string {
	var b strings.Builder
	b.WriteString("Serveur privé\n\nPour entrer, connecte-toi à DevHub sur :\n" + link + "\n\nOu scanne ce QR code :\n")
	for y := 0; y < len(rows); y += 2 {
		for x := range rows[y] {
			v := 0
			if rows[y][x] {
				v |= 2
			}
			if y+1 < len(rows) && rows[y+1][x] {
				v |= 1
			}
			b.WriteRune(rune(0xE900 + v))
		}
		b.WriteString("\n")
	}
	return b.String()
}

// The game's bindings as the pack uses them: the first N characters of the form's text
// ('%.Ns' * #form_text), one text taken out of another (a - b), and « contains ».
var (
	firstN = regexp.MustCompile(`'%\.(\d+)s'`)
	mark   = regexp.MustCompile(`#form_text - '([^']*)'`)
	dir    = regexp.MustCompile(`^\('([^']*)' \+ `)
)

func bindingsOf(c map[string]any) (texture, shown string) {
	bs, _ := c["bindings"].([]any)
	for _, b := range bs {
		m, _ := b.(map[string]any)
		src, _ := m["source_property_name"].(string)
		switch m["target_property_name"] {
		case "#texture":
			texture = src
		case "#visible":
			shown = src
		}
	}
	return
}

// evalTexture is the texture the game names from the form's text.
func evalTexture(t *testing.T, expr, text string) string {
	d := dir.FindStringSubmatch(expr)
	n := firstN.FindAllStringSubmatch(expr, -1)
	if d == nil || len(n) != 2 {
		t.Fatalf("binding %q", expr)
	}
	a, _ := strconv.Atoi(n[0][1])
	b, _ := strconv.Atoi(n[1][1])
	prefix := func(k int) string { return text[:min(k, len(text))] }
	name := strings.ReplaceAll(prefix(a), prefix(b), "")
	// The game reads a name that starts with digits as a number (« 6c » → « 6 », « 00 » →
	// « 0 », seen in game): only numbers without a leading 0 stay as they are.
	if !regexp.MustCompile(`^[1-9][0-9]*$`).MatchString(name) {
		t.Fatalf("texture name %q: the game would read another", name)
	}
	return d[1] + name
}

func evalShown(t *testing.T, expr, text string) bool {
	m := mark.FindStringSubmatch(expr)
	if m == nil {
		t.Fatalf("binding %q", expr)
	}
	// « (not ((t - m) = t)) »: t holds m; « ((t - m) = t) »: it doesn't.
	return strings.Contains(text, m[1]) == strings.HasPrefix(expr, "(not ")
}

// find is the control of that name in the screen.
func find(v any, name string) map[string]any {
	switch v := v.(type) {
	case map[string]any:
		for k, c := range v {
			if m, ok := c.(map[string]any); ok && k == name {
				return m
			}
			if f := find(c, name); f != nil {
				return f
			}
		}
	case []any:
		for _, c := range v {
			if f := find(c, name); f != nil {
				return f
			}
		}
	}
	return nil
}

func children(c map[string]any) map[string]map[string]any {
	out := map[string]map[string]any{}
	cs, _ := c["controls"].([]any)
	for _, x := range cs {
		for k, v := range x.(map[string]any) {
			out[k] = v.(map[string]any)
		}
	}
	return out
}

func pctOf(t *testing.T, v any) float64 {
	s, _ := v.(string)
	f, err := strconv.ParseFloat(strings.TrimSuffix(s, "%"), 64)
	if err != nil {
		t.Fatalf("%v", v)
	}
	return f
}

// The pack draws the QR code and the link from the form's text, with nothing to download:
// read here as the game reads them, they are the message's.
func TestThePackDrawsTheQRCodeAndTheLink(t *testing.T) {
	p, err := gatePack(true)
	if err != nil {
		t.Fatal(err)
	}
	z := packZip(t, p)
	read := func(name string) []byte {
		f, err := z.Open(name)
		if err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		b, _ := io.ReadAll(f)
		return b
	}
	var ui map[string]any
	if err := json.Unmarshal(read("ui/server_form.json"), &ui); err != nil {
		t.Fatal(err)
	}
	rnd := rand.New(rand.NewSource(7))
	links := []string{"dev.example.com/a/K7F3QZ", "a-much-longer-domain-name.example.org/a/K7F3QZ"}
	for i, n := range drawnSizes {
		rows := make([][]bool, n)
		for y := range rows {
			rows[y] = make([]bool, n)
			for x := range rows[y] {
				rows[y][x] = rnd.Intn(2) == 1
			}
		}
		link := links[i%len(links)]
		msg := glyphMessage(link, rows)
		text := drawnContent(msg)
		if text == "" {
			t.Fatalf("%d modules: not drawn", n)
		}
		// Nothing to download: no picture of the QR code or of the link.
		if b := formButtons(msg, false); len(b) != 2 {
			t.Fatalf("%d modules: buttons %v", n, b)
		}
		got := make([][]bool, n)
		for y := range got {
			got[y] = make([]bool, n)
		}
		for _, m := range drawnSizes {
			grid := find(ui, fmt.Sprintf("devhub_drawn_qr_%d", m))
			if grid == nil {
				t.Fatalf("no grid for %d modules", m)
			}
			_, shown := bindingsOf(grid)
			if evalShown(t, shown, text) != (m == n) {
				t.Fatalf("grid %d shown for %d modules: %v", m, n, m != n)
			}
		}
		cell := 100 / float64(n)
		for _, c := range children(find(ui, fmt.Sprintf("devhub_drawn_qr_%d", n))) {
			tex, _ := bindingsOf(c)
			img, err := png.Decode(bytes.NewReader(read(evalTexture(t, tex, text) + ".png")))
			if err != nil {
				t.Fatal(err)
			}
			off := c["offset"].([]any)
			x0 := int(pctOf(t, off[0])/cell + 0.5)
			y := int(pctOf(t, off[1])/cell + 0.5)
			for k := 0; k < img.Bounds().Dx(); k++ {
				if _, _, _, a := img.At(k, 0).RGBA(); a > 0 && x0+k < n {
					got[y][x0+k] = true
				} else if a > 0 {
					t.Fatalf("a dark module past the code at %d", x0+k)
				}
			}
		}
		if fmt.Sprint(got) != fmt.Sprint(rows) {
			t.Fatalf("%d modules: the pack draws another QR code", n)
		}
		// The link: the row of its length, character by character.
		drawn := ""
		shownRows := 0
		for b := range linkBuckets {
			r := find(ui, fmt.Sprintf("devhub_drawn_link_%d", b))
			if _, s := bindingsOf(r); !evalShown(t, s, text) {
				continue
			}
			shownRows++
			for k := 0; k < linkBuckets[b]; k++ {
				tex, _ := bindingsOf(children(r)[fmt.Sprintf("c%d@server_form.devhub_c%d", k, b)])
				name := evalTexture(t, tex, text)
				read(name + ".png")
				v, _ := strconv.Atoi(strings.TrimPrefix(name, "textures/devhub/c/"))
				if v -= 100; v != 0 {
					drawn += string(rune(v))
				}
			}
		}
		if shownRows != 1 || drawn != link {
			t.Fatalf("link drawn %q in %d rows", drawn, shownRows)
		}
	}
	// What the pack can't draw comes as pictures, as before.
	blank := make([][]bool, 21)
	for y := range blank {
		blank[y] = make([]bool, 21)
	}
	if drawnContent(glyphMessage("dev.example.com/a/K7F3QZ", blank)) == "" {
		t.Fatal("a 21-module code isn't drawn")
	}
	if drawnContent(qrMessage) != "" || drawnContent(glyphMessage(strings.Repeat("x", 60)+"/a/K7F3QZ", blank)) != "" {
		t.Fatal("drawn anyway")
	}
}

// The countdown drawn by the pack, played as the game plays its animations: from any time
// left the form names, the minutes and the seconds it shows count down to 0:00, the minute
// changing as the seconds go from 00 to 59.
func TestThePackDrawsTheCountdown(t *testing.T) {
	for _, period := range []int{10, 905} {
		ui := map[string]any{}
		c, err := drawnCountdown(formLang("", "", true), map[string][]byte{}, ui, period)
		if err != nil {
			t.Fatal(err)
		}
		fh := 0
		if row := find(c, "devhub_cd_row"); row != nil {
			fh = int(find(row, "devhub_cd_seconds")["size"].([]any)[1].(int))
		}
		// at is where an animation chain started at name has moved its image after s seconds.
		at := func(name string, s float64) int {
			for {
				a := ui[strings.TrimPrefix(name, "@server_form.")].(map[string]any)
				d := a["duration"].(float64)
				if s < d || a["next"] == nil {
					return a["from"].([]any)[1].(int)
				}
				s -= d
				name = a["next"].(string)
			}
		}
		shownIn := func(panel map[string]any, text string) (string, map[string]any) {
			var got []string
			var which map[string]any
			for name, x := range children(panel) {
				if _, s := bindingsOf(x); evalShown(t, s, text) {
					got = append(got, name)
					which = x
				}
			}
			if len(got) != 1 {
				t.Fatalf("period %d, %q: shown %v", period, text, got)
			}
			return got[0], which
		}
		for _, left := range []int{0, 1, 9, 10, 59, 60, 61, 119, 600, 905} {
			if left > period {
				continue
			}
			text := "devhub|25|0|" + timerMark(left)
			if _, s := bindingsOf(c); !evalShown(t, s, text) {
				t.Fatal("no countdown")
			}
			_, sec := shownIn(find(c, "devhub_cd_seconds"), text)
			mname, min := shownIn(find(c, "devhub_cd_minutes"), text)
			phases := map[string]any{"controls": ui["devhub_cdm_phases"].(map[string]any)["controls"]}
			_, phase := shownIn(phases, text)
			base := min["offset"].([]any)[1].(int)
			for el := 0; el <= left; el++ {
				s := float64(el) + 0.5
				gotS := -at(sec["offset"].(string), s) / fh
				gotM := -(base + at(phase["offset"].(string), s)) / fh
				if want := left - el; gotM != want/60 || gotS != want%60 {
					t.Fatalf("period %d, %d s left (%s), after %d s: %d:%02d, want %s", period, left, mname, el, gotM, gotS, clock(want))
				}
			}
		}
		if _, s := bindingsOf(c); evalShown(t, s, "devhub|25|0|") {
			t.Fatal("a countdown without a time")
		}
	}
}

// After « J'ai ouvert l'accès », the form comes back with the button's spinner and without
// the card's opening animations (fade, rise, QR code growing): only the spinner fades in.
// Mathéo's ask. On opening, the card is animated as before.
func TestTheWaitingFormIsNotAnimated(t *testing.T) {
	p, err := gatePack(true)
	if err != nil {
		t.Fatal(err)
	}
	z := packZip(t, p)
	f, err := z.Open("ui/server_form.json")
	if err != nil {
		t.Fatal(err)
	}
	b, _ := io.ReadAll(f)
	var ui map[string]any
	if err := json.Unmarshal(b, &ui); err != nil {
		t.Fatal(err)
	}
	form := ui["devhub_form"].(map[string]any)
	animated := find(form, "devhub_card@server_form.devhub_qr_card")
	still := find(form, "devhub_card_still@server_form.devhub_qr_card")
	if animated == nil || still == nil {
		t.Fatal("the form has no animated and still cards")
	}
	if animated["anims"] == nil || still["anims"] != nil || still["alpha"] != nil {
		t.Fatalf("animated %v, still %v", animated["anims"], still)
	}
	if a, ok := still["$devhub_qr_anims"].([]any); !ok || len(a) != 0 {
		t.Fatalf("the still card's QR code grows: %v", still["$devhub_qr_anims"])
	}
	card := ui["devhub_qr_card"].(map[string]any)
	if d, _ := card["$devhub_qr_anims|default"].([]any); len(d) != 2 || d[0] != "@server_form.devhub_qr_grow" {
		t.Fatalf("the card's QR code doesn't grow by default: %v", card["$devhub_qr_anims|default"])
	}
	if qr := find(ui["devhub_right"], "devhub_qr_bg"); qr == nil || qr["anims"] != "$devhub_qr_anims" {
		t.Fatalf("the QR code's animations aren't the card's: %v", qr)
	}
	blank := make([][]bool, 21)
	for y := range blank {
		blank[y] = make([]bool, 21)
	}
	msg := glyphMessage("dev.example.com/a/K7F3QZ", blank)
	if strings.Contains(drawnBody(msg, nil, false), waitMark) || !strings.HasSuffix(drawnBody(msg, nil, true), waitMark) {
		t.Fatal("the wait mark isn't only in the waiting form's text")
	}
	text := drawnBody(msg, nil, false)
	for _, c := range []struct {
		text     string
		animated bool
	}{{text, true}, {drawnBody(msg, nil, true), false}} {
		_, a := bindingsOf(animated)
		_, s := bindingsOf(still)
		if evalShown(t, a, c.text) != c.animated || evalShown(t, s, c.text) == c.animated {
			t.Fatalf("%q: the animated card shown %v, the still one %v", c.text, evalShown(t, a, c.text), evalShown(t, s, c.text))
		}
	}
	spin := find(form, "devhub_button_spin")
	if spin == nil {
		spin = find(ui, "devhub_button_spin")
	}
	if spin["alpha"] != "@server_form.devhub_spin_in" {
		t.Fatalf("the spinner doesn't fade in: %v", spin["alpha"])
	}
	in := ui["devhub_spin_in"].(map[string]any)
	if in["from"] != 0.0 || in["to"] != 1.0 || in["next"] != "@server_form.devhub_spin_hold" {
		t.Fatalf("spinner fade-in %v", in)
	}
}

// « Nouveau code dans 9:12 »: one normal space between « dans » and the first digit, as on
// Java, whatever the number of digits. Each minute's frame is the whole text up to the
// minutes, right-aligned: nothing empty between the text and the digits. Mathéo's ask.
func TestTheCountdownTextTouchesItsDigits(t *testing.T) {
	texts := formLang("", "", true)
	files := map[string][]byte{}
	if _, err := drawnCountdown(texts, files, map[string]any{}, 900); err != nil {
		t.Fatal(err)
	}
	if _, ok := files["textures/devhub/t/renew.png"]; ok {
		t.Fatal("the text is still apart from the minutes")
	}
	strip, err := png.Decode(bytes.NewReader(files["textures/devhub/t/timer_m.png"]))
	if err != nil {
		t.Fatal(err)
	}
	fw := strip.Bounds().Dx()
	fh := strip.Bounds().Dy() / 16
	for _, k := range []int{0, 9, 10, 15} {
		want := renewText(texts, k)
		if !strings.HasPrefix(want, "Nouveau code dans ") || !strings.HasSuffix(want, fmt.Sprintf(" %d:", k)) || strings.Contains(want, "  ") {
			t.Fatalf("%q", want)
		}
		data, _, _, err := textImage(want, false, timerScale, 0, false)
		if err != nil {
			t.Fatal(err)
		}
		img, _ := png.Decode(bytes.NewReader(data))
		x0 := fw - img.Bounds().Dx()
		for y := 0; y < img.Bounds().Dy(); y++ {
			for x := 0; x < img.Bounds().Dx(); x++ {
				_, _, _, a := img.At(x, y).RGBA()
				_, _, _, b := strip.At(x0+x, k*fh+y).RGBA()
				if a != b {
					t.Fatalf("minute %d: the frame isn't « %s » right-aligned (%d,%d)", k, want, x, y)
				}
			}
		}
	}
}
