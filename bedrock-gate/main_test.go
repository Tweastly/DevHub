package main

import (
	"encoding/base64"
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestTheMessageComesFromDevHubsHeader(t *testing.T) {
	msgs := &messages{m: map[string]entry{}}
	h := withMessage(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {}), msgs)
	r := httptest.NewRequest(http.MethodPost, "/v1/join/12345", nil)
	r.Header.Add("X-DevHub-Message", base64.StdEncoding.EncodeToString([]byte("Va sur dev.example.com/a/K7F3QZ")))
	r.Header.Add("X-DevHub-Message", base64.StdEncoding.EncodeToString([]byte("the player's own")))
	h.ServeHTTP(httptest.NewRecorder(), r)
	if got := msgs.take("12345"); got != "Va sur dev.example.com/a/K7F3QZ" {
		t.Fatalf("got %q", got)
	}
	if got := msgs.take("12345"); got != defaultMessage {
		t.Fatalf("taken once, got %q", got)
	}
}

type testWriter struct{ t *testing.T }

func (w testWriter) Write(b []byte) (int, error) { w.t.Log(string(b)); return len(b), nil }

// The pack the game downloads: a resource pack with the glyph sheet.
func TestTheFontPack(t *testing.T) {
	p, err := fontPack()
	if err != nil {
		t.Fatal(err)
	}
	if !p.HasTextures() && p.Len() == 0 {
		t.Fatal("empty pack")
	}
	if p.UUID().String() != packUUID {
		t.Fatalf("uuid %s", p.UUID())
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
