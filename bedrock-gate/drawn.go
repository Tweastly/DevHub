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
	"image/draw"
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

// drawnSizes are the QR codes the pack draws, quiet zone included (21 to 45 modules: up to
// version 6 with DevHub's quiet zone of 2). DevHub names the size of its codes (`-qr`): the
// pack then draws that one only (`onlySize`).
var drawnSizes = []int{21, 25, 29, 33, 37, 41, 45}

// onlySize keeps, of drawnSizes, the size DevHub's codes have (0: all of them).
func onlySize(n int) {
	if slices.Contains(drawnSizes, n) {
		drawnSizes = []int{n}
	}
}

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
func drawnQR(ui map[string]any, files map[string][]byte) []any {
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
		ui[fmt.Sprintf("devhub_q%d", n)] = map[string]any{
			"type": "image",
			// A strip 7 modules wide; a little higher than its row, so that no gap shows
			// between rows (rounded to the screen's pixels).
			"size":        []any{pct(cell * drawnGroup), pct(cell * 1.08)},
			"anchor_from": "top_left",
			"anchor_to":   "top_left",
			"keep_ratio":  false, // stretched to its box, overlap included
		}
		var cells []any
		for r := 0; r < n; r++ {
			for g := 0; g < drawnGroups(n); g++ {
				cells = append(cells, map[string]any{fmt.Sprintf("s%d_%d@server_form.devhub_q%d", r, g, n): map[string]any{
					"offset":   []any{pct(cell * float64(g*drawnGroup)), pct(cell * float64(r))},
					"bindings": readsAt("textures/devhub/q/", cellAt(n, r, g)),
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
func drawnLink(ui map[string]any, width, h int, tint any, files map[string][]byte) ([]any, error) {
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
		tpl := map[string]any{
			"type":        "image",
			"size":        []any{w, ch},
			"anchor_from": "left_middle",
			"anchor_to":   "left_middle",
		}
		if tint != nil {
			tpl["color"] = tint
		}
		ui[fmt.Sprintf("devhub_c%d", b)] = tpl
		var chars []any
		for i := 0; i < most; i++ {
			chars = append(chars, map[string]any{fmt.Sprintf("c%d@server_form.devhub_c%d", i, b): map[string]any{
				"offset":   []any{w * float64(i), 0},
				"bindings": readsAt("textures/devhub/c/", linkAt(i)),
			}})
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
// waitMark, in the form's text, tells the pack that the form comes back after « J'ai ouvert
// l'accès » with the button's spinner, or after Échap: the card is shown still, not animated
// as on opening.
const waitMark = "|W|"

func timerMark(left int) string {
	left = max(left, 0)
	return fmt.Sprintf("|M%d|S%d|", left/60, left%60)
}

// renewText is the countdown's text up to the minutes: « Nouveau code dans 9: ».
func renewText(texts map[string]string, minutes int) string {
	return fmt.Sprintf("%s %d:", texts["devhub.renew"], minutes)
}

// drawnCountdown is « Nouveau code dans m:ss » under the QR code, in the game itself (a
// form can't change once shown) and with nothing to download. The pack holds two small
// pictures, one under the other: the text and the minutes (« Nouveau code dans 0: » to « … 15: ») and the seconds (« 00 » to
// « 59 »), each shown through a window one frame high and moved by chains of animations:
//   - the seconds: one copy per second, each starting the 60-step loop (1 s a step) at its
//     second; the copy of the second the form's text names (`timerMark`) shows;
//   - the minutes: one panel per minute, placed on its frame, holding one copy per second,
//     whose chain stays put for that second + 1, then moves one frame a minute: the minute
//     changes when the seconds go from 00 to 59.
//
// Only the copies the text names show (a few checks a frame).
func drawnCountdown(texts map[string]string, files map[string][]byte, ui map[string]any, period int) (map[string]any, error) {
	period = max(period, 1)
	minutes := period / 60
	// The text before the minutes is in each minute's frame: one normal space between
	// « dans » and the first digit, whatever the number of digits (with the text apart, the
	// minutes' frame kept the room of « 15: », and under 10 minutes an empty digit showed
	// between them, seen in game).
	mins, mw, fh, err := frames(minutes+1, func(k int) string { return renewText(texts, k) }, true)
	if err != nil {
		return nil, err
	}
	secs, sw, _, err := frames(60, func(k int) string { return fmt.Sprintf("%02d", k) }, false)
	if err != nil {
		return nil, err
	}
	files["textures/devhub/t/timer_m.png"], files["textures/devhub/t/timer_s.png"] = mins, secs
	at := func(y int) []any { return []any{0, y} }
	// The copies share a template each (the pack's size counts: it is encrypted, so not
	// compressed).
	ui["devhub_cd_s"] = map[string]any{
		"type": "image", "texture": "textures/devhub/t/timer_s", "size": []any{sw, 60 * fh},
		"anchor_from": "top_left", "anchor_to": "top_left", "color": countdownColor,
	}
	ui["devhub_cd_m"] = map[string]any{
		"type": "image", "texture": "textures/devhub/t/timer_m", "size": []any{mw, (minutes + 1) * fh},
		"anchor_from": "top_left", "anchor_to": "top_left", "color": countdownColor,
	}
	strip := func(name, tpl, offset, shown string) map[string]any {
		return map[string]any{name + "@server_form." + tpl: map[string]any{"offset": offset, "bindings": shownFor(shown)}}
	}
	// The seconds: a loop of 60 steps.
	var secCopies []any
	for k := 0; k < 60; k++ {
		ui[fmt.Sprintf("devhub_cds_%d", k)] = map[string]any{
			"anim_type": "offset", "from": at(-k * fh), "to": at(-k * fh), "duration": 1.0,
			"next": fmt.Sprintf("@server_form.devhub_cds_%d", (k+59)%60),
		}
		secCopies = append(secCopies, strip(fmt.Sprintf("s%d", k), "devhub_cd_s", fmt.Sprintf("@server_form.devhub_cds_%d", k), fmt.Sprintf("|S%d|", k)))
	}
	// The minutes: held for the second + 1, then one frame down a minute.
	var phases []any
	for k := 0; k < 60; k++ {
		ui[fmt.Sprintf("devhub_cdm_ph_%d", k)] = map[string]any{
			"anim_type": "offset", "from": at(0), "to": at(0), "duration": float64(k + 1),
			"next": "@server_form.devhub_cdm_st_1",
		}
		phases = append(phases, strip(fmt.Sprintf("p%d", k), "devhub_cd_m", fmt.Sprintf("@server_form.devhub_cdm_ph_%d", k), fmt.Sprintf("|S%d|", k)))
	}
	for k := 1; k <= minutes+1; k++ {
		anim := map[string]any{"anim_type": "offset", "from": at(k * fh), "to": at(k * fh), "duration": 60.0}
		if k <= minutes {
			anim["next"] = fmt.Sprintf("@server_form.devhub_cdm_st_%d", k+1)
		} else {
			anim["duration"] = 86400.0
		}
		ui[fmt.Sprintf("devhub_cdm_st_%d", k)] = anim
	}
	ui["devhub_cdm_phases"] = map[string]any{"type": "panel", "size": []any{"100%", "100%"}, "controls": phases}
	var minCopies []any
	for m := 0; m <= minutes; m++ {
		minCopies = append(minCopies, map[string]any{fmt.Sprintf("devhub_cd_min_%d", m): map[string]any{
			"type": "panel", "size": []any{mw, fh}, "offset": at(-m * fh),
			"anchor_from": "top_left", "anchor_to": "top_left",
			"bindings": shownFor(fmt.Sprintf("|M%d|", m)),
			"controls": []any{map[string]any{"phases@server_form.devhub_cdm_phases": map[string]any{}}},
		}})
	}
	window := func(w int, copies []any) map[string]any {
		return map[string]any{"type": "panel", "size": []any{w, fh}, "clips_children": true, "controls": copies}
	}
	return map[string]any{
		"type":     "panel",
		"size":     []any{"100%", "100%"},
		"bindings": shownFor("|M"),
		"controls": []any{map[string]any{"devhub_cd_row": map[string]any{
			"type":        "stack_panel",
			"orientation": "horizontal",
			"size":        []any{mw + sw, fh},
			"anchor_from": "center",
			"anchor_to":   "center",
			"controls": []any{
				map[string]any{"devhub_cd_minutes": window(mw, minCopies)},
				map[string]any{"devhub_cd_seconds": window(sw, secCopies)},
			},
		}}},
	}, nil
}

// frames draws n texts one under the other, each in a frame as wide as the widest (the
// text at its right when right), and returns the picture and a frame's size in units.
func frames(n int, text func(k int) string, right bool) ([]byte, int, int, error) {
	var imgs []image.Image
	fw, fh := 0, 0
	for k := 0; k < n; k++ {
		data, w, h, err := textImage(text(k), false, timerScale, 0, false)
		if err != nil {
			return nil, 0, 0, err
		}
		img, err := png.Decode(bytes.NewReader(data))
		if err != nil {
			return nil, 0, 0, err
		}
		imgs = append(imgs, img)
		fw, fh = max(fw, w), max(fh, h)
	}
	out := image.NewNRGBA(image.Rect(0, 0, fw*textScale, n*fh*textScale))
	for k, img := range imgs {
		x := 0
		if right {
			x = fw*textScale - img.Bounds().Dx()
		}
		y := k * fh * textScale
		draw.Draw(out, image.Rect(x, y, x+img.Bounds().Dx(), y+img.Bounds().Dy()), img, image.Point{}, draw.Over)
	}
	var buf bytes.Buffer
	if err := png.Encode(&buf, out); err != nil {
		return nil, 0, 0, err
	}
	return buf.Bytes(), fw, fh, nil
}
