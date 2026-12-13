package main

import "fmt"

const (
	opHalt = iota
	opPush
	opLoad
	opStore
	opAdd
	opSub
	opMul
	opMod
	opLt
	opJmp
	opJz
	opCall
	opRet
)

// fib(32), recursive: main at 0, fib at 6
var fibCode = []int64{1, 32, 11, 6, 1, 0, 2, 0, 1, 2, 8, 10, 16, 2, 0, 12, 2, 0, 1, 1, 5, 11, 6, 1, 2, 0, 1, 2, 5, 11, 6, 1, 4, 12}

// sum of i*i % 7 for i below 30,000,000
var loopCode = []int64{1, 0, 1, 0, 2, 0, 1, 30000000, 8, 10, 33, 2, 1, 2, 0, 2, 0, 6, 1, 7, 7, 4, 3, 1, 2, 0, 1, 1, 4, 3, 0, 9, 4, 2, 1, 0}

type frame struct{ ret, fp int }

func run(code []int64) int64 {
	stack := make([]int64, 65536)
	frames := make([]frame, 0, 65536)
	sp, fp, pc := 0, 0, 0
	for {
		switch code[pc] {
		case opHalt:
			return stack[sp-1]
		case opPush:
			stack[sp] = code[pc+1]
			sp++
			pc += 2
		case opLoad:
			stack[sp] = stack[fp+int(code[pc+1])]
			sp++
			pc += 2
		case opStore:
			sp--
			stack[fp+int(code[pc+1])] = stack[sp]
			pc += 2
		case opAdd:
			sp--
			stack[sp-1] += stack[sp]
			pc++
		case opSub:
			sp--
			stack[sp-1] -= stack[sp]
			pc++
		case opMul:
			sp--
			stack[sp-1] *= stack[sp]
			pc++
		case opMod:
			sp--
			stack[sp-1] %= stack[sp]
			pc++
		case opLt:
			sp--
			if stack[sp-1] < stack[sp] {
				stack[sp-1] = 1
			} else {
				stack[sp-1] = 0
			}
			pc++
		case opJmp:
			pc = int(code[pc+1])
		case opJz:
			sp--
			if stack[sp] == 0 {
				pc = int(code[pc+1])
			} else {
				pc += 2
			}
		case opCall:
			frames = append(frames, frame{pc + 3, fp})
			fp = sp - int(code[pc+2])
			pc = int(code[pc+1])
		case opRet:
			v := stack[sp-1]
			sp = fp
			f := frames[len(frames)-1]
			frames = frames[:len(frames)-1]
			pc, fp = f.ret, f.fp
			stack[sp] = v
			sp++
		default:
			panic("bad opcode")
		}
	}
}

func main() {
	fmt.Println(run(fibCode))
	fmt.Println(run(loopCode))
}
