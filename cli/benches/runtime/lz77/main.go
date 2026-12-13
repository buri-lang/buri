package main

import (
	"bytes"
	"fmt"
)

const (
	input_   = 16 * 1024 * 1024
	hashBits = 15
	window   = 65535
	minMatch = 4
	maxMatch = 258
	chainLen = 16
)

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

func putVarint(out []byte, v int) []byte {
	for v >= 0x80 {
		out = append(out, byte(v|0x80))
		v >>= 7
	}
	return append(out, byte(v))
}

func hash4(p []byte) int {
	v := uint32(p[0]) | uint32(p[1])<<8 | uint32(p[2])<<16 | uint32(p[3])<<24
	return int((v * 2654435761) >> (32 - hashBits))
}

func compress(in []byte) []byte {
	n := len(in)
	head := make([]int32, 1<<hashBits)
	for i := range head {
		head[i] = -1
	}
	prev := make([]int32, 65536)
	var out []byte
	i, litStart := 0, 0
	for i < n {
		best, bestOff := 0, 0
		if i+minMatch <= n {
			h := hash4(in[i:])
			cand := int64(head[h])
			limit := n - i
			if limit > maxMatch {
				limit = maxMatch
			}
			for depth := 0; depth < chainLen && cand >= 0 && i-int(cand) <= window; depth++ {
				c := int(cand)
				l := 0
				for l < limit && in[c+l] == in[i+l] {
					l++
				}
				if l > best {
					best = l
					bestOff = i - c
				}
				next := int64(prev[c&0xFFFF])
				if next >= cand {
					break
				}
				cand = next
			}
		}
		if best >= minMatch {
			out = putVarint(out, i-litStart)
			out = append(out, in[litStart:i]...)
			out = putVarint(out, best)
			out = append(out, byte(bestOff), byte(bestOff>>8))
			for end := i + best; i < end; i++ {
				if i+minMatch <= n {
					h := hash4(in[i:])
					prev[i&0xFFFF] = head[h]
					head[h] = int32(i)
				}
			}
			litStart = i
		} else {
			if i+minMatch <= n {
				h := hash4(in[i:])
				prev[i&0xFFFF] = head[h]
				head[h] = int32(i)
			}
			i++
		}
	}
	out = putVarint(out, n-litStart)
	out = append(out, in[litStart:]...)
	return putVarint(out, 0)
}

func getVarint(p []byte, pos *int) int {
	v, shift := 0, 0
	for {
		b := p[*pos]
		*pos++
		v |= int(b&0x7F) << shift
		if b < 0x80 {
			return v
		}
		shift += 7
	}
}

func decompress(c []byte) []byte {
	var out []byte
	pos := 0
	for {
		lits := getVarint(c, &pos)
		out = append(out, c[pos:pos+lits]...)
		pos += lits
		l := getVarint(c, &pos)
		if l == 0 {
			return out
		}
		off := int(c[pos]) | int(c[pos+1])<<8
		pos += 2
		from := len(out) - off
		for k := 0; k < l; k++ {
			out = append(out, out[from+k])
		}
	}
}

func main() {
	vocab := make([][]byte, 200)
	for w := range vocab {
		l := 3 + nextRand()%6
		for j := int64(0); j < l; j++ {
			vocab[w] = append(vocab[w], byte('a'+nextRand()%26))
		}
	}
	var in []byte
	for len(in) < input_ {
		if nextRand()%50 == 0 {
			k := 1 + nextRand()%8
			for j := int64(0); j < k; j++ {
				in = append(in, byte(nextRand()%256))
			}
		} else {
			w := nextRand() % 200
			in = append(in, vocab[w]...)
			if nextRand()%10 == 0 {
				in = append(in, '\n')
			} else {
				in = append(in, ' ')
			}
		}
	}
	in = in[:input_]

	var h uint64 = 14695981039346656037
	total := 0
	ok := true
	for round := 0; round < 3; round++ {
		in[round*1000003] ^= 0x55
		c := compress(in)
		d := decompress(c)
		ok = ok && bytes.Equal(d, in)
		for _, b := range c {
			h ^= uint64(b)
			h *= 1099511628211
		}
		total += len(c)
	}
	status := "ok"
	if !ok {
		status = "MISMATCH"
	}
	fmt.Printf("input %d compressed %d hash %d roundtrip %s\n", len(in), total, h, status)
}
