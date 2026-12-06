package main

// The QR code and the link drawn by the pack itself, with nothing to download: the game
// downloads a picture from a link again each time it shows the form (« Chargement… » for a
// moment, even with DevHub's answer from memory), so the gate writes the QR code and the
// link into the form's text (`drawnContent`, the form's `content`, `#form_text` in the pack),
// and the pack, the same for every player, draws them from small images it holds:
//   - the QR code: for each row of modules, strips of 7 modules (`drawnGroup`), each one
//     of the 128 images `textures/devhub/q/<100 + motif>` (black modules, the others clear, on
//     the white card);
//   - the link: one image per character (`textures/devhub/c/<100 + its ASCII code>`), in
//     JetBrains Mono, each character in a box of the same width.
// Each strip and each character reads its three digits at its place in the text: the
// game's bindings can take the first N characters of a text (`'%.Ns' * #form_text`) and take
// a text out of another (`a - b`), so the three characters at p are the first p+3 minus the
// first p. The text starts with « devhub| », found nowhere else in it, so the first p
// characters are only found at its start.
// A QR code of another size, or a link too long or not in ASCII, comes as pictures as before
// (`carrier`).

import (
	"bytes"
	_ "embed"
	"fmt"
	"image"
	"image/color"
	"image/png"
	"math"
	"slices"
	"strconv"
	"strings"
	"sync"

	"golang.org/x/image/font"
	"golang.org/x/image/font/opentype"
	"golang.org/x/image/math/fixed"
)

//go:embed fonts/jetbrains-mono.ttf
var fontMono []byte

// drawnSizes are the QR codes the pack draws (21 to 41 modules: versions 1 to 6).
var drawnSizes = []int{21, 25, 29, 33, 37, 41}

// drawnGroup is how many modules one strip image holds.
const drawnGroup = 7

// drawnLinkMax is the longest link the pack draws, in characters.
const drawnLinkMax = 48

// linkBuckets are the link's lengths the pack lays out: up to the first at full size, up
// to the second smaller, so that it fits its box.
var linkBuckets = []int{35, drawnLinkMax}

// drawnHeadLen is the length of the text's head: « devhub|NN|B| » (the QR code's size, the
// link's bucket).
const drawnHeadLen = len("devhub|21|0|")

// drawnWidth is how many characters of the text each strip or character takes: three
// digits, 100 + its value (`token`). Not hex: the game reads a texture's name that starts
// with digits as a number (« 6c » became « 6 », « 00 » became « 0 »: missing textures, pink
// and black, seen in game), so every name is a number of three digits, without a leading 0.
const drawnWidth = 3

func token(v int) string { return strconv.Itoa(100 + v) }

func drawnGroups(n int) int { return (n + drawnGroup - 1) / drawnGroup }

// linkAt and cellAt are where a character of the link and a strip of the QR code are in the
// text.
func linkAt(i int) int { return drawnHeadLen + drawnWidth*i }

func cellAt(n, row, group int) int {
	return drawnHeadLen + drawnWidth*drawnLinkMax + drawnWidth*(row*drawnGroups(n)+group)
}

// drawnContent is the form's text from which the pack draws the message's QR code and link,
// or "" when it can't (they then come as pictures).
func drawnContent(message string) string {
	rows := qrModules(message)
	n := len(rows)
	if !slices.Contains(drawnSizes, n) {
		return ""
	}
	link := formLang(message, "", true)["devhub.link"]
	if link == "" || len(link) > drawnLinkMax {
		return ""
	}
	for i := 0; i < len(link); i++ {
		if link[i] < 0x20 || link[i] > 0x7e {
			return ""
		}
	}
	bucket := 0
	for len(link) > linkBuckets[bucket] {
		bucket++
	}
	var b strings.Builder
	fmt.Fprintf(&b, "devhub|%02d|%d|", n, bucket)
	for i := 0; i < drawnLinkMax; i++ {
		c := byte(0)
		if i < len(link) {
			c = link[i]
		}
		fmt.Fprint(&b, token(int(c)))
	}
	for _, row := range rows {
		if len(row) != n {
			return ""
		}
		for g := 0; g < drawnGroups(n); g++ {
			v := 0
			for k := 0; k < drawnGroup; k++ {
				if x := g*drawnGroup + k; x < n && row[x] {
					v |= 1 << (drawnGroup - 1 - k)
				}
			}
			fmt.Fprint(&b, token(v))
		}
	}
	return b.String()
}

// slice is the binding expression of the three characters at p in the form's text.
func slice(p int) string {
	return fmt.Sprintf("(('%%.%ds' * #form_text) - ('%%.%ds' * #form_text))", p+drawnWidth, p)
}

// readsAt is an image whose texture is dir + the three characters at p of the form's text.
func readsAt(dir string, p int) []any {
	return []any{
		map[string]any{"binding_name": "#form_text", "binding_condition": "always_when_visible"},
		map[string]any{
			"binding_type":         "view",
			"binding_condition":    "always_when_visible",
			"source_property_name": "('" + dir + "' + " + slice(p) + ")",
			"target_property_name": "#texture",
		},
	}
}

// shownFor is a binding that shows a control only when the form's text holds mark.
func shownFor(mark string) []any {
	return []any{
		map[string]any{"binding_name": "#form_text"},
		map[string]any{
			"binding_type":         "view",
			"source_property_name": "(not ((#form_text - '" + mark + "') = #form_text))",
			"target_property_name": "#visible",
		},
	}
}

func pct(v float64) string { return fmt.Sprintf("%.4f%%", v) }

// drawnQR are the QR code's grids, one per size, each shown only for its size: a strip
// per row and per 7 modules. The strips' images go to files.
func drawnQR(files map[string][]byte) []any {
	for v := 0; v < 1<<drawnGroup; v++ {
		img := image.NewNRGBA(image.Rect(0, 0, drawnGroup, 1))
		for k := 0; k < drawnGroup; k++ {
			if v&(1<<(drawnGroup-1-k)) != 0 {
				img.SetNRGBA(k, 0, color.NRGBA{0, 0, 0, 255})
			}
		}
		var buf bytes.Buffer
		_ = png.Encode(&buf, img)
		files["textures/devhub/q/"+token(v)+".png"] = buf.Bytes()
	}
	var grids []any
	for _, n := range drawnSizes {
		cell := 100 / float64(n)
		var cells []any
		for r := 0; r < n; r++ {
			for g := 0; g < drawnGroups(n); g++ {
				cells = append(cells, map[string]any{fmt.Sprintf("s%d_%d", r, g): map[string]any{
					"type": "image",
					// A strip 7 modules wide; a little higher than its row, so that no gap
					// shows between rows (rounded to the screen's pixels).
					"size":        []any{pct(cell * drawnGroup), pct(cell * 1.08)},
					"offset":      []any{pct(cell * float64(g*drawnGroup)), pct(cell * float64(r))},
					"anchor_from": "top_left",
					"anchor_to":   "top_left",
					"keep_ratio":  false, // stretched to its box, overlap included
					"bindings":    readsAt("textures/devhub/q/", cellAt(n, r, g)),
				}})
			}
		}
		grids = append(grids, map[string]any{fmt.Sprintf("devhub_drawn_qr_%d", n): map[string]any{
			"type":     "panel",
			"size":     []any{"100%", "100%"},
			"layer":    2,
			"bindings": shownFor(fmt.Sprintf("devhub|%02d|", n)),
			"controls": cells,
		}})
	}
	return grids
}

var (
	monoOnce sync.Once
	mono     *opentype.Font
)

// drawnLink is the link drawn character by character in a box of width units × h, one row
// of boxes per bucket (`linkBuckets`), each shown only for its bucket. The characters'
// images, white (tinted by the box's colour), go to files.
func drawnLink(width, h int, tint any, files map[string][]byte) ([]any, error) {
	monoOnce.Do(func() { mono, _ = opentype.Parse(fontMono) })
	if mono == nil {
		return nil, fmt.Errorf("no monospace font")
	}
	size := bodyEm * textScale
	face, err := opentype.NewFace(mono, &opentype.FaceOptions{Size: size, DPI: 72, Hinting: font.HintingNone})
	if err != nil {
		return nil, err
	}
	defer face.Close()
	adv, _ := face.GlyphAdvance('0')
	advPx := adv.Ceil()
	hPx := h * textScale
	m := face.Metrics()
	pad := (hPx - (m.Ascent + m.Descent).Ceil()) / 2
	for c := 0x20; c <= 0x7e; c++ {
		img := image.NewNRGBA(image.Rect(0, 0, advPx, hPx))
		d := &font.Drawer{Dst: img, Src: image.NewUniform(color.NRGBA{255, 255, 255, 255}), Face: face}
		d.Dot = fixed.Point26_6{X: 0, Y: fixed.I(pad) + m.Ascent}
		d.DrawString(string(rune(c)))
		var buf bytes.Buffer
		if err := png.Encode(&buf, img); err != nil {
			return nil, err
		}
		files["textures/devhub/c/"+token(c)+".png"] = buf.Bytes()
	}
	// The end of a short link: nothing.
	var buf bytes.Buffer
	_ = png.Encode(&buf, image.NewNRGBA(image.Rect(0, 0, 1, 1)))
	files["textures/devhub/c/"+token(0)+".png"] = buf.Bytes()

	full := float64(advPx) / textScale // a character's width at full size, in units
	var rows []any
	for b, most := range linkBuckets {
		w := math.Min(full, float64(width)/float64(most))
		ch := float64(h) * w / full
		var chars []any
		for i := 0; i < most; i++ {
			c := map[string]any{
				"type":        "image",
				"size":        []any{w, ch},
				"offset":      []any{w * float64(i), 0},
				"anchor_from": "left_middle",
				"anchor_to":   "left_middle",
				"bindings":    readsAt("textures/devhub/c/", linkAt(i)),
			}
			if tint != nil {
				c["color"] = tint
			}
			chars = append(chars, map[string]any{fmt.Sprintf("c%d", i): c})
		}
		rows = append(rows, map[string]any{fmt.Sprintf("devhub_drawn_link_%d", b): map[string]any{
			"type":     "panel",
			"size":     []any{"100%", "100%"},
			"bindings": shownFor(fmt.Sprintf("|%d|", b)),
			"controls": chars,
		}})
	}
	return rows, nil
}

// timerMark is the end of the form's text that tells the pack's countdown the time left
// (`drawnCountdown`): minutes and seconds, each found nowhere else in the text.
func timerMark(left int) string {
	left = max(left, 0)
	return fmt.Sprintf("|M%d|S%d|", left/60, left%60)
}

// drawnCountdown is « Nouveau code dans m:ss » under the QR code with nothing to download:
// the pack holds the picture of every second from the period down to 0:00
// (`textures/devhub/t/timer`, `timerPicture`), and one copy of it for each time left, which
// starts the countdown's chain of animations (`countdown`) at that second; only the copy of
// the time left the form's text names (`timerMark`) shows, found by its minute then its
// second (a few checks a frame, not one per second of the period).
func drawnCountdown(texts map[string]string, files map[string][]byte, period int) (map[string]any, error) {
	period = max(period, 1)
	_, pw, h, err := textImage(texts["devhub.renew"]+" ", false, timerScale, 0, false)
	if err != nil {
		return nil, err
	}
	fw, fh, cols, rows, err := timerGrid(period)
	if err != nil {
		return nil, err
	}
	strip, err := timerPicture(period, period)
	if err != nil {
		return nil, err
	}
	files["textures/devhub/t/timer.png"] = strip
	minutes := map[int][]any{}
	for left := 0; left <= period; left++ {
		minutes[left/60] = append(minutes[left/60], map[string]any{fmt.Sprintf("devhub_cd_at_%d", left): map[string]any{
			"type":        "image",
			"texture":     "textures/devhub/t/timer",
			"size":        []any{cols * fw, rows * fh},
			"anchor_from": "top_left",
			"anchor_to":   "top_left",
			"offset":      fmt.Sprintf("@server_form.devhub_cd_%d", period-left),
			"color":       countdownColor,
			"bindings":    shownFor(fmt.Sprintf("|S%d|", left%60)),
		}})
	}
	var window []any
	for m := 0; m <= period/60; m++ {
		window = append(window, map[string]any{fmt.Sprintf("devhub_cd_min_%d", m): map[string]any{
			"type":     "panel",
			"size":     []any{"100%", "100%"},
			"bindings": shownFor(fmt.Sprintf("|M%d|", m)),
			"controls": minutes[m],
		}})
	}
	return map[string]any{
		"type":     "panel",
		"size":     []any{"100%", "100%"},
		"bindings": shownFor("devhub|"),
		"controls": []any{map[string]any{"devhub_cd_drawn_row": map[string]any{
			"type":        "stack_panel",
			"orientation": "horizontal",
			"size":        []any{pw + fw, max(h, fh)},
			"anchor_from": "center",
			"anchor_to":   "center",
			"controls": []any{
				map[string]any{"devhub_cd_drawn_prefix": map[string]any{
					"type": "image", "texture": "textures/devhub/t/renew", "size": []any{pw, h}, "color": countdownColor,
				}},
				map[string]any{"devhub_cd_drawn_window": map[string]any{
					"type":           "panel",
					"size":           []any{fw, fh},
					"clips_children": true,
					"controls":       window,
				}},
			},
		}}},
	}, nil
}
