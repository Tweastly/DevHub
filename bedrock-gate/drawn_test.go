package main

import (
	"archive/zip"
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
	return strings.Contains(text, m[1])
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
	data := make([]byte, p.Len())
	if _, err := p.ReadAt(data, 0); err != nil && err != io.EOF {
		t.Fatal(err)
	}
	z, _ := zip.NewReader(bytes.NewReader(data), int64(len(data)))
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
				tex, _ := bindingsOf(children(r)[fmt.Sprintf("c%d", k)])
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

// The countdown drawn by the pack: for each time left, only its copy of the strip shows,
// started at that second of the countdown's chain.
func TestThePackDrawsTheCountdown(t *testing.T) {
	p, err := gatePack(true)
	if err != nil {
		t.Fatal(err)
	}
	data := make([]byte, p.Len())
	if _, err := p.ReadAt(data, 0); err != nil && err != io.EOF {
		t.Fatal(err)
	}
	z, _ := zip.NewReader(bytes.NewReader(data), int64(len(data)))
	f, err := z.Open("ui/server_form.json")
	if err != nil {
		t.Fatal(err)
	}
	var ui map[string]any
	if err := json.NewDecoder(f).Decode(&ui); err != nil {
		t.Fatal(err)
	}
	if _, err := z.Open("textures/devhub/t/timer.png"); err != nil {
		t.Fatal(err)
	}
	period := int(qrEvery.Seconds())
	blank := make([][]bool, 21)
	for y := range blank {
		blank[y] = make([]bool, 21)
	}
	base := drawnContent(glyphMessage("dev.example.com/a/K7F3QZ", blank))
	for left := 0; left <= period; left++ {
		text := base + timerMark(left)
		shown := 0
		for m := 0; m <= period/60; m++ {
			panel := find(ui, fmt.Sprintf("devhub_cd_min_%d", m))
			if _, s := bindingsOf(panel); !evalShown(t, s, text) {
				continue
			}
			for name, c := range children(panel) {
				if _, s := bindingsOf(c); evalShown(t, s, text) {
					shown++
					if name != fmt.Sprintf("devhub_cd_at_%d", left) || c["offset"] != fmt.Sprintf("@server_form.devhub_cd_%d", period-left) {
						t.Fatalf("%d s left: %s from %v", left, name, c["offset"])
					}
				}
			}
		}
		if shown != 1 {
			t.Fatalf("%d s left: %d countdowns shown", left, shown)
		}
	}
	// No countdown without a time in the text.
	for m := 0; m <= period/60; m++ {
		if _, s := bindingsOf(find(ui, fmt.Sprintf("devhub_cd_min_%d", m))); evalShown(t, s, base) {
			t.Fatal("a countdown without a time")
		}
	}
}

// Past a minute, the countdown's copies are found by minute then second.
func TestTheDrawnCountdownPastAMinute(t *testing.T) {
	const period = 605
	c, err := drawnCountdown(formLang("", "", true), map[string][]byte{}, period)
	if err != nil {
		t.Fatal(err)
	}
	for _, left := range []int{0, 9, 59, 60, 61, 119, 600, 605} {
		text := "devhub|21|0|" + timerMark(left)
		shown := []string{}
		for m := 0; m <= period/60; m++ {
			panel := find(c, fmt.Sprintf("devhub_cd_min_%d", m))
			if _, s := bindingsOf(panel); !evalShown(t, s, text) {
				continue
			}
			for name, x := range children(panel) {
				if _, s := bindingsOf(x); evalShown(t, s, text) {
					shown = append(shown, name)
				}
			}
		}
		if fmt.Sprint(shown) != fmt.Sprintf("[devhub_cd_at_%d]", left) {
			t.Fatalf("%d s left: %v", left, shown)
		}
	}
}
