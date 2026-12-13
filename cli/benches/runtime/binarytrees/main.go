package main

import "fmt"

type Node struct{ left, right *Node }

func make_(depth int) *Node {
	if depth > 0 {
		return &Node{make_(depth - 1), make_(depth - 1)}
	}
	return &Node{}
}

func check(n *Node) int64 {
	if n.left != nil {
		return 1 + check(n.left) + check(n.right)
	}
	return 1
}

func main() {
	n := 18
	minDepth, maxDepth := 4, n
	stretch := maxDepth + 1
	fmt.Printf("stretch tree of depth %d\t check: %d\n", stretch, check(make_(stretch)))
	longLived := make_(maxDepth)
	for d := minDepth; d <= maxDepth; d += 2 {
		iterations := int64(1) << uint(maxDepth-d+minDepth)
		var sum int64
		for i := int64(0); i < iterations; i++ {
			sum += check(make_(d))
		}
		fmt.Printf("%d\t trees of depth %d\t check: %d\n", iterations, d, sum)
	}
	fmt.Printf("long lived tree of depth %d\t check: %d\n", maxDepth, check(longLived))
}
