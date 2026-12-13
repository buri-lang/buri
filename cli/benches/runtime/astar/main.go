// astar from Roc's benchmarks: Roc's A* (an open set sorted by cost with
// Roc's quicksort on every step, a cost map, a came-from map, and a
// reconstructed path for every cost update). Roc runs it on a 4-node graph;
// this runs it on a generated grid with walls so it is long enough to time.
package main

import (
	"fmt"
	"slices"
)

const N = 200

type candidate struct {
	cost     float64
	position int64
}

// Roc's Quicksort.sort_by(.cost): Lomuto partition, LT and EQ go left.
func partition(a []candidate, low, high int) int {
	pivot := a[high].cost
	i := low
	for j := low; j < high; j++ {
		if a[j].cost <= pivot {
			a[i], a[j] = a[j], a[i]
			i++
		}
	}
	a[i], a[high] = a[high], a[i]
	return i
}

func quicksort(a []candidate, low, high int) {
	if low < high {
		p := partition(a, low, high)
		quicksort(a, low, p-1)
		quicksort(a, p+1, high)
	}
}

func abs(x int64) int64 {
	if x < 0 {
		return -x
	}
	return x
}

func heuristic(p, goal int64) float64 {
	return float64(abs(p%N-goal%N) + abs(p/N-goal/N))
}

func neighbours(wall []bool, p int64) []int64 {
	x, y := p%N, p/N
	out := make([]int64, 0, 4)
	if y > 0 && !wall[p-N] {
		out = append(out, p-N)
	}
	if y < N-1 && !wall[p+N] {
		out = append(out, p+N)
	}
	if x > 0 && !wall[p-1] {
		out = append(out, p-1)
	}
	if x < N-1 && !wall[p+1] {
		out = append(out, p+1)
	}
	return out
}

func pathLength(cameFrom map[int64]int64, goal int64) int64 {
	var n int64
	p, ok := cameFrom[goal]
	for ok {
		n++
		p, ok = cameFrom[p]
	}
	return n
}

func main() {
	seed := int64(42)
	wall := make([]bool, N*N)
	for i := range wall {
		seed = seed * 48271 % 2147483647
		wall[i] = seed%100 < 25
	}
	start, goal := int64(0), int64(N*N-1)
	for _, p := range []int64{start, start + 1, start + N, goal, goal - 1, goal - N} {
		wall[p] = false
	}

	costs := map[int64]float64{start: 0}
	cameFrom := map[int64]int64{}
	evaluated := map[int64]bool{}
	open := []int64{start}
	var candidates []candidate
	steps, found := int64(0), int64(-1)
	for len(open) > 0 {
		candidates = candidates[:0]
		for _, p := range open {
			if c, ok := costs[p]; ok {
				candidates = append(candidates, candidate{c + heuristic(p, goal), p})
			}
		}
		if len(candidates) == 0 {
			break
		}
		quicksort(candidates, 0, len(candidates)-1)
		current := candidates[0].position
		steps++
		if current == goal {
			found = pathLength(cameFrom, goal)
			break
		}
		at := slices.Index(open, current)
		open[at] = open[len(open)-1]
		open = open[:len(open)-1]
		evaluated[current] = true
		for _, nb := range neighbours(wall, current) {
			if evaluated[nb] {
				continue
			}
			if !slices.Contains(open, nb) {
				open = append(open, nb)
			}
			// update_cost: the distance is the length of the path through current.
			oldFrom, hadFrom := cameFrom[nb]
			cameFrom[nb] = current
			distance := float64(pathLength(cameFrom, nb))
			if prev, ok := costs[nb]; ok && !(distance < prev) {
				if hadFrom {
					cameFrom[nb] = oldFrom
				}
			} else {
				costs[nb] = distance
			}
		}
	}
	fmt.Printf("steps: %d\npath length: %d\n", steps, found)
}
