package main

// The portal's texts as images: the game's bitmap font, the only one a pack can change,
// is the game's font everywhere while the pack is loaded (the game server's screens too,
// after the switch). Each label of the gate's screens becomes an image of its text in
// DevHub's font (Instrument Sans), drawn smooth, in the player's language (one pack per
// language, the game's language read at login, `packHook.fetch`).

import (
	"bytes"
	_ "embed"
	"encoding/json"
	"fmt"
	"image"
	"image/color"
	"image/draw"
	"image/png"
	"math"
	"strconv"
	"strings"
	"sync"
	"time"

	"golang.org/x/image/font"
	"golang.org/x/image/font/opentype"
	"golang.org/x/image/math/fixed"
)

//go:embed fonts/instrument-sans.ttf
var fontRegular []byte

//go:embed fonts/instrument-sans-bold.ttf
var fontBold []byte

// textScale is how many image pixels make one interface unit: 4 keeps letters sharp up to
// the game's interface scale 4.
const textScale = 4

// bodyEm is the font size of a plain label, in interface units: about the size of the
// game's own text (its line is 10 units).
const bodyEm = 7.6

var (
	fontsOnce sync.Once
	fonts     [2]*opentype.Font
)

func loadFonts() {
	fontsOnce.Do(func() {
		fonts[0], _ = opentype.Parse(fontRegular)
		fonts[1], _ = opentype.Parse(fontBold)
	})
}

// textImage draws text in white (the screen tints it), at scale times the plain size,
// wrapped at wrap units when wrap > 0, centered when center. It returns the PNG and its
// size in interface units.
func textImage(text string, bold bool, scale float64, wrap int, center bool) ([]byte, int, int, error) {
	loadFonts()
	f := fonts[0]
	if bold {
		f = fonts[1]
	}
	if f == nil {
		return nil, 0, 0, fmt.Errorf("no font")
	}
	size := bodyEm * scale * textScale
	face, err := opentype.NewFace(f, &opentype.FaceOptions{Size: size, DPI: 72, Hinting: font.HintingNone})
	if err != nil {
		return nil, 0, 0, err
	}
	defer face.Close()
	d := &font.Drawer{Face: face}
	width := func(s string) int { return d.MeasureString(s).Ceil() }
	lines := []string{text}
	if wrap > 0 {
		lines = nil
		for _, para := range strings.Split(text, "\n") {
			line := ""
			for _, w := range strings.Fields(para) {
				try := strings.TrimSpace(line + " " + w)
				if line != "" && width(try) > wrap*textScale {
					lines = append(lines, line)
					line = w
				} else {
					line = try
				}
			}
			lines = append(lines, line)
		}
	}
	m := face.Metrics()
	lineH := int(math.Ceil(size * 1.3))
	w := 1
	for _, l := range lines {
		w = max(w, width(l))
	}
	// Whole units, so that a pixel of the image falls on a pixel of the screen.
	wu := (w + textScale - 1) / textScale
	hu := (lineH*len(lines) + textScale - 1) / textScale
	img := image.NewNRGBA(image.Rect(0, 0, wu*textScale, hu*textScale))
	d.Dst = img
	d.Src = image.NewUniform(color.NRGBA{255, 255, 255, 255})
	pad := (lineH - (m.Ascent + m.Descent).Ceil()) / 2
	for i, l := range lines {
		x := 0
		if center {
			x = (wu*textScale - width(l)) / 2
		}
		d.Dot = fixed.Point26_6{X: fixed.I(x), Y: fixed.I(i*lineH+pad) + m.Ascent}
		d.DrawString(l)
	}
	var buf bytes.Buffer
	if err := png.Encode(&buf, img); err != nil {
		return nil, 0, 0, err
	}
	return buf.Bytes(), wu, hu, nil
}

// wrapWidth is where a label's text wraps, in units, by the label's name (the column it
// sits in): the others stay on one line.
var wrapWidth = map[string]int{
	"devhub_intro":  170,
	"devhub_t_text": 192,
}

// textScreens turns every label of the gate's screens into an image of its text in DevHub's
// font: texts gives each key's text (the pack's language), files gets the images. The
// buttons' labels show the image the gate names as the button's text (`buttonText`).
func textScreens(screen []byte, texts map[string]string, files map[string][]byte) ([]byte, error) {
	var ui map[string]any
	if err := json.Unmarshal(screen, &ui); err != nil {
		return nil, err
	}
	var fail error
	var walk func(v any)
	walk = func(v any) {
		switch v := v.(type) {
		case map[string]any:
			for name, child := range v {
				if l, ok := child.(map[string]any); ok && l["type"] == "label" {
					img, err := labelImage(name, l, texts, files)
					if err != nil && fail == nil {
						fail = err
					}
					if img != nil {
						v[name] = img
						continue
					}
				}
				walk(child)
			}
		case []any:
			for _, c := range v {
				walk(c)
			}
		}
	}
	walk(ui)
	if fail != nil {
		return nil, fail
	}
	// The countdown drawn by the pack, with nothing to download (`drawnCountdown`).
	timerDrawn, err := drawnCountdown(texts, files, int(qrEvery/time.Second))
	if err != nil {
		return nil, err
	}
	// The QR code's place (`"devhub_carrier": "qr"` in the screen) and the items of every
	// carried picture.
	var mark func(v any)
	mark = func(v any) {
		switch v := v.(type) {
		case map[string]any:
			for name, child := range v {
				if c, ok := child.(map[string]any); ok {
					if n, ok := c["devhub_carrier"].(string); ok {
						box := carried(n, c["size"].([]any))
						if n == "qr" || n == "timer" {
							// Or drawn by the pack from the form's text (`drawnQR`,
							// `drawnCountdown`).
							drawn := []any{map[string]any{"drawn": timerDrawn}}
							if n == "qr" {
								drawn = drawnQR(files)
							}
							box["size"] = []any{"100%", "100%"}
							box = map[string]any{
								"type":     "panel",
								"size":     c["size"],
								"controls": append([]any{map[string]any{"carried": box}}, drawn...),
							}
						}
						for _, k := range []string{"layer", "anchor_from", "anchor_to", "offset"} {
							if x, ok := c[k]; ok {
								box[k] = x
							}
						}
						v[name] = box
						continue
					}
				}
				mark(child)
			}
		case []any:
			for _, c := range v {
				mark(c)
			}
		}
	}
	mark(ui)
	// While the game downloads a picture: a spinner on the QR code's card, « Chargement… »
	// in the link's box and the address's.
	data, w, h, err := textImage(texts["devhub.loading"], false, 1, 0, false)
	if err != nil {
		return nil, err
	}
	files["textures/devhub/t/loading.png"] = data
	text := map[string]any{"type": "image", "texture": "textures/devhub/t/loading", "size": []any{w, h}, "color": countdownColor, "anchor_from": "left_middle", "anchor_to": "left_middle"}
	centered := map[string]any{}
	for k, v := range text {
		centered[k] = v
	}
	centered["anchor_from"], centered["anchor_to"] = "center", "center"
	loading := map[string]map[string]any{
		"qr": {
			"type": "image", "texture": "textures/devhub/spin_btn", "uv_size": []any{64, 64},
			"uv": "@server_form.devhub_spin_anim", "size": []any{"18%", "18%"},
			"anchor_from": "center", "anchor_to": "center", // near black (#111), as on the button
		},
		"link": text,
		"addr": centered,
	}
	for _, n := range []string{"qr", "link", "addr"} {
		ui["devhub_carried_"+n] = carriedItem(n, loading[n])
	}
	timer, err := countdown(texts, files, ui, int(qrEvery/time.Second))
	if err != nil {
		return nil, err
	}
	ui["devhub_carried_timer"] = timer
	return json.MarshalIndent(ui, "", "  ")
}

// countdownColor is the countdown's grey (the steps' text).
var countdownColor = []any{0.72, 0.7, 0.67}

// timerScale is the countdown's text size (a plain label's is 1).
const timerScale = 0.9

// clock is a countdown's time: « m:ss ».
func clock(r int) string { return fmt.Sprintf("%d:%02d", r/60, r%60) }

// timerGrid is how the countdown's picture (`timerPicture`) lays out its frames, one per
// second: each fw × fh units (the widest time), cols to a row, period+1 frames.
func timerGrid(period int) (fw, fh, cols, rows int, err error) {
	widest, ww := "0", 0
	for d := 0; d <= 9; d++ {
		_, w, _, err := textImage(fmt.Sprint(d), false, timerScale, 0, false)
		if err != nil {
			return 0, 0, 0, 0, err
		}
		if w > ww {
			widest, ww = fmt.Sprint(d), w
		}
	}
	text := strings.Map(func(r rune) rune {
		if r >= '0' && r <= '9' {
			return rune(widest[0])
		}
		return r
	}, clock(period))
	if _, fw, fh, err = textImage(text, false, timerScale, 0, false); err != nil {
		return 0, 0, 0, 0, err
	}
	fw++
	cols = max(1, min(period+1, 4000/(fw*textScale)))
	rows = (period + cols) / cols
	return fw, fh, cols, rows, nil
}

// timerPictures keeps the countdown's pictures already drawn, by time left.
var timerPictures sync.Map

// timerPicture is the countdown's picture for a form shown r seconds before its QR code
// renews: frame k (`timerGrid`) reads r-k seconds, then 0:00. The pack shows one frame at a
// time, one more each second (`countdown`).
func timerPicture(r, period int) ([]byte, error) {
	r = min(max(r, 0), period)
	if b, ok := timerPictures.Load(r); ok {
		return b.([]byte), nil
	}
	fw, fh, cols, rows, err := timerGrid(period)
	if err != nil {
		return nil, err
	}
	loadFonts()
	if fonts[0] == nil {
		return nil, fmt.Errorf("no font")
	}
	size := bodyEm * timerScale * textScale
	face, err := opentype.NewFace(fonts[0], &opentype.FaceOptions{Size: size, DPI: 72, Hinting: font.HintingNone})
	if err != nil {
		return nil, err
	}
	defer face.Close()
	img := image.NewNRGBA(image.Rect(0, 0, cols*fw*textScale, rows*fh*textScale))
	d := &font.Drawer{Dst: img, Src: image.NewUniform(color.NRGBA{255, 255, 255, 255}), Face: face}
	m := face.Metrics()
	lineH := int(math.Ceil(size * 1.3))
	pad := (lineH - (m.Ascent + m.Descent).Ceil()) / 2
	for k := 0; k <= period; k++ {
		x, y := k%cols*fw*textScale, k/cols*fh*textScale
		d.Dot = fixed.Point26_6{X: fixed.I(x), Y: fixed.I(y+pad) + m.Ascent}
		d.DrawString(clock(max(r-k, 0)))
	}
	var buf bytes.Buffer
	if err := png.Encode(&buf, img); err != nil {
		return nil, err
	}
	timerPictures.Store(r, buf.Bytes())
	return buf.Bytes(), nil
}

// countdown is the item of the countdown under the QR code (`devhub:timer`, a form whose QR
// code renews itself, `showFormUntil`): « Nouveau code dans m:ss », down to 0:00, in the
// game itself (a form can't change once shown; a new one each second would blink). The
// time left when the form opens is the player's own: the picture DevHub serves for it
// (`timerPicture`, the button's image) holds every second's frame, and the pack moves it
// one frame each second behind a window one frame large (offset animations, added to ui).
func countdown(texts map[string]string, files map[string][]byte, ui map[string]any, period int) (map[string]any, error) {
	period = max(period, 1)
	data, pw, h, err := textImage(texts["devhub.renew"]+" ", false, timerScale, 0, false)
	if err != nil {
		return nil, err
	}
	files["textures/devhub/t/renew.png"] = data
	fw, fh, cols, rows, err := timerGrid(period)
	if err != nil {
		return nil, err
	}
	for k := 0; k <= period; k++ {
		at := []any{-(k % cols) * fw, -(k / cols) * fh}
		anim := map[string]any{"anim_type": "offset", "from": at, "to": at, "duration": 1.0}
		if k < period {
			anim["next"] = fmt.Sprintf("@server_form.devhub_cd_%d", k+1)
		} else {
			anim["duration"] = 86400.0 // 0:00 until the form goes
		}
		ui[fmt.Sprintf("devhub_cd_%d", k)] = anim
	}
	strip := map[string]any{
		"type":        "image",
		"size":        []any{cols * fw, rows * fh},
		"anchor_from": "top_left",
		"anchor_to":   "top_left",
		"offset":      "@server_form.devhub_cd_0",
		"color":       countdownColor,
		"bindings":    carriedImage(),
	}
	return map[string]any{
		"type": "panel",
		"size": []any{"100%", "100%"},
		"bindings": []any{
			map[string]any{"binding_type": "collection_details", "binding_collection_name": "form_buttons"},
			map[string]any{"binding_name": "#form_button_text", "binding_type": "collection", "binding_collection_name": "form_buttons"},
			map[string]any{"binding_type": "view", "source_property_name": "(#form_button_text = 'devhub:timer')", "target_property_name": "#visible"},
		},
		"controls": []any{map[string]any{"devhub_cd_row": map[string]any{
			"type":        "stack_panel",
			"orientation": "horizontal",
			"size":        []any{pw + fw, max(h, fh)},
			"anchor_from": "center",
			"anchor_to":   "center",
			"controls": []any{
				map[string]any{"devhub_cd_prefix": map[string]any{
					"type": "image", "texture": "textures/devhub/t/renew", "size": []any{pw, h}, "color": countdownColor,
				}},
				map[string]any{"devhub_cd_window": map[string]any{
					"type":           "panel",
					"size":           []any{fw, fh},
					"clips_children": true,
					"controls":       []any{map[string]any{"devhub_cd_strip": strip}},
				}},
			},
		}}},
	}, nil
}

// recolor draws a white text image in c (its alpha kept).
func recolor(data []byte, c color.NRGBA) ([]byte, error) {
	src, err := png.Decode(bytes.NewReader(data))
	if err != nil {
		return nil, err
	}
	b := src.Bounds()
	out := image.NewNRGBA(b)
	for y := b.Min.Y; y < b.Max.Y; y++ {
		for x := b.Min.X; x < b.Max.X; x++ {
			_, _, _, a := src.At(x, y).RGBA()
			out.SetNRGBA(x, y, color.NRGBA{c.R, c.G, c.B, uint8(a >> 8)})
		}
	}
	var buf bytes.Buffer
	if err := png.Encode(&buf, out); err != nil {
		return nil, err
	}
	return buf.Bytes(), nil
}

// buttonImages are the buttons' texts, by the name the gate gives as the button's text.
var buttonImages = map[string]string{"open": "devhub.open", "close": "devhub.close"}

func buttonText(name string) string { return "textures/devhub/t/button_" + name }

func labelImage(name string, l map[string]any, texts map[string]string, files map[string][]byte) (map[string]any, error) {
	text, _ := l["text"].(string)
	keep := func(img map[string]any, keys ...string) map[string]any {
		for _, k := range keys {
			if v, ok := l[k]; ok {
				img[k] = v
			}
		}
		return img
	}
	if text == "#form_button_text" {
		for key, k := range buttonImages {
			data, _, _, err := textImage(texts[k], false, 1, 0, false)
			if err != nil {
				return nil, err
			}
			// Drawn in their colours (the label isn't tinted): near black (#111) on the
			// orange button, like its spinner (Mathéo's choice), light on the dark one.
			c := color.NRGBA{242, 241, 237, 255}
			if key == "open" {
				c = color.NRGBA{17, 17, 17, 255}
			}
			if data, err = recolor(data, c); err != nil {
				return nil, err
			}
			files[buttonText(key)+".png"] = data
		}
		// While the player waits for their access, the first button shows the pack's
		// spinner (`devhub_button_spin`) for 3 s, then its text again
		// (`devhub_button_label_wait`), in the game itself: closing and sending the form
		// again showed the world for a few frames.
		files[buttonText("wait")+".png"] = files[buttonText("open")+".png"]
		return keep(map[string]any{
			"type":       "image",
			"size":       []any{"100% - 8px", 10},
			"keep_ratio": true,
			"bindings": []any{map[string]any{
				"binding_name":            "#form_button_text",
				"binding_name_override":   "#texture",
				"binding_type":            "collection",
				"binding_collection_name": "form_buttons",
			}, map[string]any{
				"binding_name":            "#form_button_text",
				"binding_type":            "collection",
				"binding_collection_name": "form_buttons",
			}, map[string]any{
				// Waiting, the spinner then `devhub_button_label_wait` take its place.
				"binding_type":         "view",
				"source_property_name": "(not (#form_button_text = '" + buttonText("wait") + "'))",
				"target_property_name": "#visible",
			}},
		}, "color", "layer", "anchor_from", "anchor_to", "offset"), nil
	}
	if u, ok := pictures[text]; ok {
		// The player's own text: a picture DevHub serves (`picture`), carried by a button the
		// pack doesn't show; the box is always as large, the text drawn in it.
		_, _, h, err := textImage("Ag", false, 1, 0, false)
		if err != nil {
			return nil, err
		}
		box := carried(u.kind, []any{u.width, h})
		if u.kind == "link" {
			// Or drawn by the pack from the form's text (`drawnLink`), with nothing to
			// download.
			drawn, err := drawnLink(u.width, h, l["color"], files)
			if err != nil {
				return nil, err
			}
			box["size"] = []any{"100%", "100%"}
			box = map[string]any{
				"type":     "panel",
				"size":     []any{u.width, h},
				"controls": append([]any{map[string]any{"carried": box}}, drawn...),
			}
		}
		return keep(box, "layer", "anchor_from", "anchor_to", "offset"), nil
	}
	if strings.HasPrefix(text, "devhub.") {
		text = texts[text]
	} else if strings.HasPrefix(text, "#") {
		return nil, nil // a binding of the game's: left as it is
	}
	scale, _ := l["font_scale_factor"].(float64)
	if scale == 0 {
		scale = 1
	}
	center := l["text_alignment"] == "center"
	bold := strings.Contains(name, "title")
	data, w, h, err := textImage(text, bold, scale, wrapWidth[name], center)
	if err != nil {
		return nil, err
	}
	tex := "textures/devhub/t/" + strings.TrimPrefix(name, "devhub_")
	files[tex+".png"] = data
	img := keep(map[string]any{"type": "image", "texture": tex, "size": []any{w, h}}, "color", "layer")
	size, _ := l["size"].([]any)
	if len(size) > 0 {
		if s, ok := size[0].(string); ok && s == "100%" {
			// A row of a column: a panel as high as the text, the text in it.
			img["anchor_from"], img["anchor_to"] = "left_middle", "left_middle"
			if center {
				img["anchor_from"], img["anchor_to"] = "center", "center"
			}
			return keep(map[string]any{
				"type":     "panel",
				"size":     []any{"100%", h},
				"controls": []any{map[string]any{"text": img}},
			}, "anchor_from", "anchor_to", "offset", "layer"), nil
		}
	}
	return keep(img, "anchor_from", "anchor_to", "offset"), nil
}

// pictures are the labels whose text is the player's own: the link and the address they
// typed. Each is a picture DevHub serves (`/a/<code>/b/link.png`, `addr.png`, drawn by
// `picture`), carried by a button of the form (`carrier`), in a box width units wide.
var pictures = map[string]struct {
	width  int
	center bool
	kind   string
}{
	"devhub.link":            {width: 160, kind: "link"},
	"devhub.transfer.server": {width: 180, center: true, kind: "addr"},
}

// carried shows the picture of the form's button named `devhub:<name>` (`carrier`), in a box
// of that size: the form's buttons again (the same factory as the buttons' row), of which
// only that one is visible, so it alone takes the box (`collection_index` outside a factory
// is ignored by the game: every picture showed the first button's, tried).
func carried(name string, size []any) map[string]any {
	return map[string]any{
		"type":            "stack_panel",
		"orientation":     "vertical",
		"size":            size,
		"collection_name": "form_buttons",
		"factory": map[string]any{
			"name":        "buttons",
			"control_ids": map[string]any{"button": "@server_form.devhub_carried_" + name},
		},
		"bindings": []any{map[string]any{
			"binding_name":          "#form_button_contents",
			"binding_name_override": "#collection_length",
		}},
	}
}

// carriedItem is one button of `carried`'s list: its picture, shown only for `devhub:<name>`.
// loading, if any, shows in its place while the game downloads the picture: it reads the
// picture's texture (« loading » meanwhile, as the game's own form buttons do).
func carriedItem(name string, loading map[string]any) map[string]any {
	controls := []any{map[string]any{"picture": map[string]any{
		"type":     "image",
		"size":     []any{"100%", "100%"},
		"bindings": carriedImage(),
	}}}
	if loading != nil {
		l := map[string]any{"layer": 1}
		for k, v := range loading {
			l[k] = v
		}
		l["bindings"] = []any{map[string]any{
			"binding_type":          "view",
			"source_control_name":   "picture",
			"resolve_sibling_scope": true,
			"source_property_name":  "((#texture = '') or (#texture = 'loading'))",
			"target_property_name":  "#visible",
		}}
		controls = append(controls, map[string]any{"loading": l})
	}
	return map[string]any{
		"type": "panel",
		"size": []any{"100%", "100%"},
		"bindings": []any{
			map[string]any{"binding_type": "collection_details", "binding_collection_name": "form_buttons"},
			map[string]any{"binding_name": "#form_button_text", "binding_type": "collection", "binding_collection_name": "form_buttons"},
			map[string]any{"binding_type": "view", "source_property_name": "(#form_button_text = 'devhub:" + name + "')", "target_property_name": "#visible"},
		},
		"controls": controls,
	}
}

// carriedImage binds an image to its button's picture (the form's `form_buttons`).
func carriedImage() []any {
	return []any{
		map[string]any{
			"binding_name":            "#form_button_texture",
			"binding_name_override":   "#texture",
			"binding_type":            "collection",
			"binding_collection_name": "form_buttons",
		},
		map[string]any{
			"binding_name":            "#form_button_texture_file_system",
			"binding_name_override":   "#texture_file_system",
			"binding_type":            "collection",
			"binding_collection_name": "form_buttons",
		},
		// While the game downloads a picture its texture is "loading" (as in the game's own
		// form buttons): hidden until then, or the missing texture (pink and black) shows.
		map[string]any{
			"binding_type":         "view",
			"source_property_name": "(not ((#texture = '') or (#texture = 'loading')))",
			"target_property_name": "#visible",
		},
	}
}

// picture draws a player's own text (kind "link" or "addr") as the pack's box expects it:
// as wide as the box, the text at the left (or centered), made smaller if it doesn't fit.
func picture(kind, text string) ([]byte, error) {
	if kind == "timer" {
		r, err := strconv.Atoi(text)
		if err != nil {
			return nil, err
		}
		return timerPicture(r, int(qrEvery/time.Second))
	}
	for _, u := range pictures {
		if u.kind != kind {
			continue
		}
		data, w, h, err := textImage(text, false, 1, 0, false)
		if err != nil {
			return nil, err
		}
		src, err := png.Decode(bytes.NewReader(data))
		if err != nil {
			return nil, err
		}
		out := image.NewNRGBA(image.Rect(0, 0, u.width*textScale, h*textScale))
		sw, sh := w*textScale, h*textScale
		if w > u.width {
			// Smaller, to fit: drawn again at the size that fits.
			data, _, _, err = textImage(text, false, float64(u.width)/float64(w), 0, false)
			if err != nil {
				return nil, err
			}
			if src, err = png.Decode(bytes.NewReader(data)); err != nil {
				return nil, err
			}
			sw, sh = src.Bounds().Dx(), src.Bounds().Dy()
		}
		x := 0
		if u.center {
			x = (out.Bounds().Dx() - sw) / 2
		}
		y := (out.Bounds().Dy() - sh) / 2
		draw.Draw(out, image.Rect(x, y, x+sw, y+sh), src, image.Point{}, draw.Over)
		var buf bytes.Buffer
		if err := png.Encode(&buf, out); err != nil {
			return nil, err
		}
		return buf.Bytes(), nil
	}
	return nil, fmt.Errorf("no picture %q", kind)
}
