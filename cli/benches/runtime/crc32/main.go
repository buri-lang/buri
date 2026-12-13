package main

import "fmt"

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

func makeTable() [256]uint32 {
	var table [256]uint32
	for n := uint32(0); n < 256; n++ {
		c := n
		for k := 0; k < 8; k++ {
			if c&1 != 0 {
				c = 0xEDB88320 ^ (c >> 1)
			} else {
				c >>= 1
			}
		}
		table[n] = c
	}
	return table
}

func crc32(table *[256]uint32, buf []byte) uint32 {
	c := uint32(0xFFFFFFFF)
	for _, b := range buf {
		c = table[(c^uint32(b))&0xFF] ^ (c >> 8)
	}
	return c ^ 0xFFFFFFFF
}

func main() {
	const length = 16 * 1024 * 1024
	buf := make([]byte, length)
	for i := range buf {
		buf[i] = byte(nextRand() & 0xFF)
	}
	table := makeTable()
	var acc uint32
	for pass := 0; pass < 25; pass++ {
		buf[pass*7919] ^= 1
		c := crc32(&table, buf)
		acc = (acc ^ c) * 16777619
	}
	fmt.Println(crc32(&table, buf), acc)
}
