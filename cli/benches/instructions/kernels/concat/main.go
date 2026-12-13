package main

import (
	"fmt"
	"strings"
)

func main() {
	var s strings.Builder
	for i := 0; i < 3000000; i++ {
		s.WriteString("ab")
	}
	fmt.Println(s.Len())
}
