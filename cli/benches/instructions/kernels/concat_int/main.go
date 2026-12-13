package main

import (
	"fmt"
	"strconv"
	"strings"
)

func main() {
	var s strings.Builder
	var digits [24]byte
	for i := int64(0); i < 1000000; i++ {
		s.Write(strconv.AppendInt(digits[:0], i, 10))
	}
	fmt.Println(s.Len())
}
