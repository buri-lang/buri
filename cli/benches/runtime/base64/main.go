// base64 from Roc's benchmarks: Roc's encoder (three bytes to a 24-bit word
// to four characters, padding with '=') and decoder, run as Roc's test does
// on "Hello World", then on a 1,000,000-byte generated buffer 200 times;
// the checksum covers the last round's encoded text.
package main

import (
	"bytes"
	"fmt"
)

const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"

func bitsToChars(out []byte, bits uint32, missing int) []byte {
	c3, c4 := byte('='), byte('=')
	if missing < 2 {
		c3 = alphabet[(bits>>6)&63]
	}
	if missing < 1 {
		c4 = alphabet[bits&63]
	}
	return append(out, alphabet[bits>>18], alphabet[(bits>>12)&63], c3, c4)
}

func encode(b []byte) []byte {
	var out []byte
	i := 0
	for ; len(b)-i >= 3; i += 3 {
		out = bitsToChars(out, uint32(b[i])<<16|uint32(b[i+1])<<8|uint32(b[i+2]), 0)
	}
	switch len(b) - i {
	case 2:
		out = bitsToChars(out, uint32(b[i])<<16|uint32(b[i+1])<<8, 1)
	case 1:
		out = bitsToChars(out, uint32(b[i])<<16, 2)
	}
	return out
}

func charBits(c byte) uint32 {
	switch {
	case c >= 'A' && c <= 'Z':
		return uint32(c - 'A')
	case c >= 'a' && c <= 'z':
		return uint32(c-'a') + 26
	case c >= '0' && c <= '9':
		return uint32(c-'0') + 52
	case c == '+':
		return 62
	case c == '/':
		return 63
	}
	return 0
}

func decode(s []byte) []byte {
	var out []byte
	for i := 0; i+4 <= len(s); i += 4 {
		bits := charBits(s[i])<<18 | charBits(s[i+1])<<12 | charBits(s[i+2])<<6 | charBits(s[i+3])
		out = append(out, byte(bits>>16))
		if s[i+2] != '=' {
			out = append(out, byte(bits>>8))
		}
		if s[i+3] != '=' {
			out = append(out, byte(bits))
		}
	}
	return out
}

func main() {
	e := encode([]byte("Hello World"))
	d := decode(e)
	fmt.Printf("encoded: %s\ndecoded: %s\n", e, d)

	const n = 1000000
	input := make([]byte, n)
	seed := int64(42)
	for i := range input {
		seed = seed * 48271 % 2147483647
		input[i] = byte(seed & 255)
	}
	a, b := uint32(1), uint32(0)
	encodedLen := 0
	same := true
	for round := 0; round < 200; round++ {
		part := input[:n-round]
		enc := encode(part)
		dec := decode(enc)
		same = same && bytes.Equal(dec, part)
		encodedLen += len(enc)
		if round == 199 {
			for _, c := range enc {
				a = (a + uint32(c)) % 65521
				b = (b + a) % 65521
			}
		}
	}
	result := "ok"
	if !same {
		result = "FAILED"
	}
	fmt.Printf("encoded bytes: %d\nchecksum: %d\nround trip: %s\n", encodedLen, b<<16|a, result)
}
