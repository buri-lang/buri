package main

import "os"

// kostya/benchmarks bf/bench.b
const source = ">++[<+++++++++++++>-]<[[>+>+<<-]>[<+>-]++++++++[>++++++++<-]>.[-]<<>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[-]<-]<-]<-]<-]<-]<-]<-]++++++++++."

const (
	opAdd = iota
	opMove
	opOpen
	opClose
	opOut
)

type op struct {
	kind int
	arg  int
}

func compile(src string) []op {
	var ops []op
	var stack []int
	for i := 0; i < len(src); i++ {
		c := src[i]
		switch c {
		case '+', '-':
			d := 1
			if c == '-' {
				d = -1
			}
			if len(ops) > 0 && ops[len(ops)-1].kind == opAdd {
				ops[len(ops)-1].arg += d
			} else {
				ops = append(ops, op{opAdd, d})
			}
		case '>', '<':
			d := 1
			if c == '<' {
				d = -1
			}
			if len(ops) > 0 && ops[len(ops)-1].kind == opMove {
				ops[len(ops)-1].arg += d
			} else {
				ops = append(ops, op{opMove, d})
			}
		case '[':
			stack = append(stack, len(ops))
			ops = append(ops, op{opOpen, 0})
		case ']':
			open := stack[len(stack)-1]
			stack = stack[:len(stack)-1]
			ops[open].arg = len(ops)
			ops = append(ops, op{opClose, open})
		case '.':
			ops = append(ops, op{opOut, 0})
		}
	}
	return ops
}

func main() {
	ops := compile(source)
	tape := make([]byte, 30000)
	var out []byte
	ptr := 0
	for pc := 0; pc < len(ops); pc++ {
		o := ops[pc]
		switch o.kind {
		case opAdd:
			tape[ptr] += byte(o.arg)
		case opMove:
			ptr += o.arg
		case opOpen:
			if tape[ptr] == 0 {
				pc = o.arg
			}
		case opClose:
			if tape[ptr] != 0 {
				pc = o.arg
			}
		case opOut:
			out = append(out, tape[ptr])
		}
	}
	os.Stdout.Write(out)
}
