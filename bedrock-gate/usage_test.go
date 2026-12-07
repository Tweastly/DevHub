package main

import (
	"encoding/json"
	"net"
	"net/http/httptest"
	"testing"
)

func TestUsageCountsThePlayersSocketAndPlayers(t *testing.T) {
	a, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer a.Close()
	b, err := net.ListenPacket("udp4", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer b.Close()
	c := counted{a}
	rx0, tx0 := usage.rx.Load(), usage.tx.Load()
	if _, err := c.WriteTo(make([]byte, 100), b.LocalAddr()); err != nil {
		t.Fatal(err)
	}
	if _, err := b.WriteTo(make([]byte, 40), a.LocalAddr()); err != nil {
		t.Fatal(err)
	}
	if _, _, err := c.ReadFrom(make([]byte, 1500)); err != nil {
		t.Fatal(err)
	}
	if usage.tx.Load()-tx0 != 100 || usage.rx.Load()-rx0 != 40 {
		t.Fatalf("tx %d rx %d", usage.tx.Load()-tx0, usage.rx.Load()-rx0)
	}
	leave := playerIn()
	w := httptest.NewRecorder()
	serveStats(w)
	var got map[string]int64
	if err := json.Unmarshal(w.Body.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	if got["players"] < 1 || got["joins"] < 1 || got["tx"] < 100 {
		t.Fatalf("stats %v", got)
	}
	leave()
	if usage.players.Load() != got["players"]-1 {
		t.Fatal("player not counted out")
	}
}
