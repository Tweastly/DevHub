package main

import (
	"encoding/json"
	"net"
	"net/http"
	"sync/atomic"
)

// What the gate does, for DevHub's « Porte Minecraft » card (`GET /devhub/stats` on its
// signaling port, loopback only): bytes received and sent on the players' WebRTC socket
// (the traffic with the Internet; the gate's leg to a game server stays on the server),
// the players in the gate now and since it started. CPU and RAM DevHub reads itself, in
// /proc of the gate's process.
var usage struct {
	rx, tx, players, joins atomic.Int64
}

// counted is the players' UDP socket, its bytes counted.
type counted struct{ net.PacketConn }

func (c counted) ReadFrom(b []byte) (int, net.Addr, error) {
	n, a, err := c.PacketConn.ReadFrom(b)
	if n > 0 {
		usage.rx.Add(int64(n))
	}
	return n, a, err
}

func (c counted) WriteTo(b []byte, a net.Addr) (int, error) {
	n, err := c.PacketConn.WriteTo(b, a)
	if n > 0 {
		usage.tx.Add(int64(n))
	}
	return n, err
}

// playerIn counts a player in the gate until the returned func is called.
func playerIn() func() {
	usage.players.Add(1)
	usage.joins.Add(1)
	return func() { usage.players.Add(-1) }
}

func serveStats(w http.ResponseWriter) {
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(map[string]int64{
		"rx":      usage.rx.Load(),
		"tx":      usage.tx.Load(),
		"players": usage.players.Load(),
		"joins":   usage.joins.Load(),
	})
}
