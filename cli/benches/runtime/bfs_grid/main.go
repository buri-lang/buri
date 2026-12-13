package main

import "fmt"

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

const (
	W = 2000
	H = 2000
)

func main() {
	wall := make([]bool, W*H)
	for i := range wall {
		wall[i] = nextRand()%100 < 30
	}
	dist := make([]int32, W*H)
	queue := make([]int32, W*H)
	dirs := [4][2]int{{1, 0}, {-1, 0}, {0, 1}, {0, -1}}
	var check int64
	for round := 0; round < 12; round++ {
		start := int(nextRand() % (W * H))
		wall[start] = false
		for i := range dist {
			dist[i] = -1
		}
		head, tail := 0, 0
		dist[start] = 0
		queue[tail] = int32(start)
		tail++
		var reached, total, far int64
		for head < tail {
			at := int(queue[head])
			head++
			x, y, d := at%W, at/W, dist[at]
			reached++
			total += int64(d)
			far = max(far, int64(d))
			for _, dir := range dirs {
				nx, ny := x+dir[0], y+dir[1]
				if nx < 0 || nx >= W || ny < 0 || ny >= H {
					continue
				}
				nb := ny*W + nx
				if wall[nb] || dist[nb] >= 0 {
					continue
				}
				dist[nb] = d + 1
				queue[tail] = int32(nb)
				tail++
			}
		}
		check = (check*31 + reached*7 + total + far) % 1000000007
		if round == 0 {
			fmt.Println(reached, total, far)
		}
	}
	fmt.Println(check)
}
