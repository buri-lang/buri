package main

import "fmt"

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

type Node struct {
	child  [26]int32
	prefix int32
	ends   int32
}

func randomWord(w []byte) int {
	n := 3 + int(nextRand()%8)
	for i := 0; i < n; i++ {
		w[i] = byte('a' + nextRand()%7)
	}
	return n
}

func main() {
	nodes := []Node{{}}
	w := make([]byte, 16)
	for i := 0; i < 400000; i++ {
		n := randomWord(w)
		at := 0
		nodes[at].prefix++
		for _, ch := range w[:n] {
			c := ch - 'a'
			if nodes[at].child[c] == 0 {
				nodes = append(nodes, Node{})
				nodes[at].child[c] = int32(len(nodes) - 1)
			}
			at = int(nodes[at].child[c])
			nodes[at].prefix++
		}
		nodes[at].ends++
	}
	var prefixTotal, found int64
	for i := 0; i < 4000000; i++ {
		n := randomWord(w)
		exact := i%2 == 0
		if !exact {
			n = 1 + n/2
		}
		at := 0
		for _, ch := range w[:n] {
			c := nodes[at].child[ch-'a']
			if c == 0 {
				at = -1
				break
			}
			at = int(c)
		}
		if at < 0 {
			continue
		}
		if exact {
			found += int64(nodes[at].ends)
		} else {
			prefixTotal += int64(nodes[at].prefix)
		}
	}
	fmt.Println(len(nodes), found, prefixTotal)
}
