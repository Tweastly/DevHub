package main

// Front mode (-front): the gate runs in the game's own project, in a container of DevHub's
// image (`src/portguard/front.rs`), and Docker publishes the game's public port on it (TCP
// for the signaling, UDP for WebRTC and the server list). Every player comes through it; it
// asks DevHub about the player's address (not a ticket: DevHub never sees the connection) on
// DevHub's control port, each line starting with the front's secret:
//   "<secret> CHECK <ip>"        → "OPEN <end, unix>" or "CLOSED <portal>"
//   "<secret> LOGOUT <ip> [code]" → "OK"
//   "<secret> MESSAGE <ip>"      → "MESSAGE <age s> <base64>" (the form's message)
//   "<secret> FRESH <ip>"        → "MESSAGE 0 <base64>" (a new link and QR code)
// The answers that opened an address are kept with their end: if DevHub doesn't answer, an
// address already open still comes in until its access ends, no other (choice of Mathéo).

import (
	"bufio"
	"bytes"
	"encoding/base64"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"strconv"
	"strings"
	"sync"
	"time"
)

// frontSecret is set in front mode (DEVHUB_GATE_SECRET); frontUpstream is the game server
// on the project's network (-upstream).
var (
	frontSecret   string
	frontUpstream string
)

// frontOpen keeps the addresses DevHub last said were open, with the end of their access.
var frontOpen = struct {
	sync.Mutex
	m map[string]int64
}{m: map[string]int64{}}

// frontLine sends DevHub one line and reads its answer (5 s at most).
func frontLine(verb, rest string) (string, error) {
	if control == "" {
		return "", errors.New("no DevHub to ask")
	}
	c, err := net.DialTimeout("tcp", control, 3*time.Second)
	if err != nil {
		return "", err
	}
	defer c.Close()
	_ = c.SetDeadline(time.Now().Add(5 * time.Second))
	if _, err := fmt.Fprintf(c, "%s %s %s\n", frontSecret, verb, rest); err != nil {
		return "", err
	}
	line, err := bufio.NewReader(io.LimitReader(c, 64*1024)).ReadString('\n')
	if err != nil {
		return "", err
	}
	line = strings.TrimSpace(line)
	if line == "" || line == "ERR" {
		return "", fmt.Errorf("DevHub refused %s", verb)
	}
	return line, nil
}

// frontAsk is ask in front mode: the token is the player's address ("<ip>", or "<ip> <code>"
// for LOGOUT), the game server always frontUpstream.
func frontAsk(verb, token string, now time.Time) (string, bool, error) {
	ip, _, _ := strings.Cut(token, " ")
	answer, err := frontLine(verb, token)
	return frontVerdict(ip, answer, err, now)
}

func frontVerdict(ip, answer string, err error, now time.Time) (string, bool, error) {
	frontOpen.Lock()
	defer frontOpen.Unlock()
	for k, end := range frontOpen.m {
		if end <= now.Unix() {
			delete(frontOpen.m, k)
		}
	}
	if err != nil {
		// DevHub down: what was open stays open until its end.
		if end, ok := frontOpen.m[ip]; ok && end > now.Unix() {
			return frontUpstream, true, nil
		}
		return frontUpstream, false, err
	}
	if rest, ok := strings.CutPrefix(answer, "OPEN"); ok {
		end, perr := strconv.ParseInt(strings.TrimSpace(rest), 10, 64)
		if perr != nil {
			end = now.Unix() + 60
		}
		frontOpen.m[ip] = end
		return frontUpstream, true, nil
	}
	delete(frontOpen.m, ip)
	return frontUpstream, false, nil
}

// frontMessage is the message of a player's form, from DevHub, with its link's age.
func frontMessage(verb, ip string) (string, time.Duration, error) {
	answer, err := frontLine(verb, ip)
	if err != nil {
		return "", 0, err
	}
	rest, ok := strings.CutPrefix(answer, "MESSAGE ")
	if !ok {
		return "", 0, fmt.Errorf("bad answer %q", answer)
	}
	age, b64, _ := strings.Cut(rest, " ")
	secs, _ := strconv.Atoi(age)
	m, err := base64.StdEncoding.DecodeString(b64)
	if err != nil || len(m) > maxMessage {
		return "", 0, errors.New("bad message")
	}
	return string(m), time.Duration(secs) * time.Second, nil
}

// remoteIP is the address a request came from.
func remoteIP(r *http.Request) string {
	host, _, err := net.SplitHostPort(r.RemoteAddr)
	if err != nil {
		return r.RemoteAddr
	}
	if ip := net.ParseIP(host); ip != nil {
		if v4 := ip.To4(); v4 != nil {
			return v4.String()
		}
		return ip.String()
	}
	return host
}

// frontJoin notes what to show a player joining through the front: DevHub's message, or
// the plain one if DevHub doesn't answer (an open address still comes in).
func frontJoin(r *http.Request, msgs *messages) {
	ip := remoteIP(r)
	text, age, err := frontMessage("MESSAGE", ip)
	if err != nil {
		text = unknownMessage
		if signalLog != nil {
			signalLog.Warn("DevHub ne répond pas (message)", "err", err)
		}
	}
	msgs.put(strings.TrimPrefix(r.URL.Path, "/v1/join/"), text, serverOf(r.Host), ip, age)
}

// frontList answers the server list's request (GET /v1/join…) with the game server's own
// answer.
func frontList(w http.ResponseWriter, r *http.Request) {
	client := &http.Client{Timeout: 5 * time.Second}
	res, err := client.Get("http://" + frontUpstream + r.URL.RequestURI())
	if err != nil {
		http.Error(w, "", http.StatusBadGateway)
		return
	}
	defer res.Body.Close()
	for k, v := range res.Header {
		if k != "Connection" && k != "Content-Length" {
			w.Header()[k] = v
		}
	}
	w.WriteHeader(res.StatusCode)
	_, _ = io.Copy(w, io.LimitReader(res.Body, 1<<20))
}

// rakNetMagic is in every RakNet offline message (the server list's ping).
var rakNetMagic = []byte{0x00, 0xff, 0xff, 0x00, 0xfe, 0xfe, 0xfe, 0xfe, 0xfd, 0xfd, 0xfd, 0xfd, 0x12, 0x34, 0x56, 0x78}

// isRakNetPing tells a RakNet unconnected ping (0x01 or 0x02, time, magic) from WebRTC's
// packets (STUN's first byte is 0x00 or 0x01 too, but has no magic there).
func isRakNetPing(b []byte) bool {
	return len(b) >= 25 && (b[0] == 0x01 || b[0] == 0x02) && bytes.Equal(b[9:25], rakNetMagic)
}

// listedConn is the front's UDP socket for WebRTC: the server list's pings on the same port
// go to the game server, and its pongs back to the player.
type listedConn struct {
	net.PacketConn
	pinging chan struct{}
}

func newListedConn(c net.PacketConn) *listedConn {
	return &listedConn{PacketConn: c, pinging: make(chan struct{}, 32)}
}

func (c *listedConn) ReadFrom(b []byte) (int, net.Addr, error) {
	for {
		n, addr, err := c.PacketConn.ReadFrom(b)
		if err != nil || !isRakNetPing(b[:n]) {
			return n, addr, err
		}
		select {
		case c.pinging <- struct{}{}:
			ping := append([]byte(nil), b[:n]...)
			go func() {
				defer func() { <-c.pinging }()
				if pong := pingUpstream(ping); pong != nil {
					_, _ = c.PacketConn.WriteTo(pong, addr)
				}
			}()
		default: // too many at once: dropped
		}
	}
}

// pingUpstream asks the game server for its pong.
func pingUpstream(ping []byte) []byte {
	u, err := net.Dial("udp", frontUpstream)
	if err != nil {
		return nil
	}
	defer u.Close()
	_ = u.SetDeadline(time.Now().Add(time.Second))
	if _, err := u.Write(ping); err != nil {
		return nil
	}
	buf := make([]byte, 1500)
	n, err := u.Read(buf)
	if err != nil {
		return nil
	}
	return buf[:n]
}
