package main

// The gate's pack, encrypted the way Bedrock reads encrypted packs (Mathéo's ask): every file
// but manifest.json is encrypted with AES-256-CFB8 under its own key (the IV is the key's
// first 16 bytes), and contents.json lists the files with their keys, itself encrypted with
// the pack's key, which the gate sends to the game with the pack (`ResourcePacksInfo`,
// `resource.Pack.WithContentKey`). contents.json starts with a header of 256 bytes: version
// (4 zero bytes), FC B9 CF 9B, 8 zero bytes, the UUID's length (36) and the pack's UUID,
// zeros. The keys are drawn from the pack's content: the same pack has the same keys and
// bytes, so the game keeps the copy it downloaded (kept by UUID and version).

import (
	"crypto/aes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
)

// packKey is a key of 32 letters and digits drawn from the pack's digest and a label.
func packKey(digest []byte, label string) string {
	const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"
	sum := sha256.Sum256(append(append([]byte{}, digest...), label...))
	key := make([]byte, 32)
	for i := range key {
		key[i] = alphabet[int(sum[i])%len(alphabet)]
	}
	return string(key)
}

// cfb8 encrypts data with AES-256 in CFB8 mode, the IV being the key's first 16 bytes.
func cfb8(key string, data []byte) []byte {
	block, err := aes.NewCipher([]byte(key))
	if err != nil {
		panic(err) // a key is always 32 bytes
	}
	reg := []byte(key[:16])
	out := make([]byte, len(data))
	stream := make([]byte, aes.BlockSize)
	for i, b := range data {
		block.Encrypt(stream, reg)
		c := b ^ stream[0]
		out[i] = c
		copy(reg, reg[1:])
		reg[len(reg)-1] = c
	}
	return out
}

// plainFiles stay readable in an encrypted pack.
var plainFiles = map[string]bool{"manifest.json": true, "pack_icon.png": true, "bug_pack_icon.png": true}

// encryptPack encrypts the pack's files in place, adds contents.json and returns the pack's
// key.
func encryptPack(files map[string][]byte, uuid string, digest []byte) (string, error) {
	if len(uuid) != 36 {
		return "", fmt.Errorf("pack UUID %q", uuid)
	}
	type entry struct {
		Path string `json:"path"`
		Key  string `json:"key"`
	}
	var list []entry
	for _, name := range sortedNames(files) {
		if plainFiles[name] {
			continue
		}
		k := packKey(digest, "file:"+name)
		files[name] = cfb8(k, files[name])
		list = append(list, entry{Path: name, Key: k})
	}
	body, err := json.Marshal(map[string]any{"content": list})
	if err != nil {
		return "", err
	}
	key := packKey(digest, "pack")
	head := make([]byte, 256)
	copy(head[4:], []byte{0xFC, 0xB9, 0xCF, 0x9B})
	head[16] = byte(len(uuid))
	copy(head[17:], uuid)
	files["contents.json"] = append(head, cfb8(key, body)...)
	return key, nil
}
