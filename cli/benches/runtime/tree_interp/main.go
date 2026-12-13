package main

import (
	"fmt"
	"os"
	"strings"
)

const source = "let total = 0;\nlet i = 1;\nwhile (i < 300000) {\n  let x = i;\n  let steps = 0;\n  while (x != 1) {\n    if (x % 2 == 0) { x = x / 2; } else { x = 3 * x + 1; }\n    steps = steps + 1;\n  }\n  total = total + steps;\n  i = i + 1;\n}\nprint total;\nlet count = 0;\nlet n = 2;\nwhile (n < 40000) {\n  let d = 2;\n  let prime = 1;\n  while (d * d <= n && prime) {\n    if (n % d == 0) { prime = 0; }\n    d = d + 1;\n  }\n  count = count + prime;\n  n = n + 1;\n}\nprint count;\nprint -(total - count) * 2 + (7 > 3 || 0);\n"

const (
	tNum = iota
	tIdent
	tPunct
	tEOF
)

type token struct {
	kind  int
	text  string
	value int64
}

func isDigit(c byte) bool { return c >= '0' && c <= '9' }
func isAlpha(c byte) bool { return c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' || c == '_' }

func lex(src string) []token {
	var out []token
	i := 0
	for {
		for i < len(src) && (src[i] == ' ' || src[i] == '\n' || src[i] == '\t' || src[i] == '\r') {
			i++
		}
		if i == len(src) {
			return append(out, token{kind: tEOF})
		}
		start := i
		switch {
		case isDigit(src[i]):
			var v int64
			for i < len(src) && isDigit(src[i]) {
				v = v*10 + int64(src[i]-'0')
				i++
			}
			out = append(out, token{tNum, src[start:i], v})
		case isAlpha(src[i]):
			for i < len(src) && (isAlpha(src[i]) || isDigit(src[i])) {
				i++
			}
			out = append(out, token{tIdent, src[start:i], 0})
		default:
			i++
			if i < len(src) {
				switch src[start : i+1] {
				case "==", "!=", "<=", ">=", "&&", "||":
					i++
				}
			}
			out = append(out, token{tPunct, src[start:i], 0})
		}
	}
}

const (
	eNum = iota
	eVar
	eNeg
	eAdd
	eSub
	eMul
	eDiv
	eMod
	eLt
	eLe
	eGt
	eGe
	eEq
	eNe
	eAnd
	eOr
)

type expr struct {
	kind  int
	value int64
	l, r  *expr
}

const (
	sAssign = iota
	sWhile
	sIf
	sPrint
)

type stmt struct {
	kind        int
	slot        int
	e           *expr
	body, other []*stmt
}

type opSpec struct {
	text string
	kind int
}

var levels = [][]opSpec{
	{{"||", eOr}},
	{{"&&", eAnd}},
	{{"==", eEq}, {"!=", eNe}},
	{{"<", eLt}, {"<=", eLe}, {">", eGt}, {">=", eGe}},
	{{"+", eAdd}, {"-", eSub}},
	{{"*", eMul}, {"/", eDiv}, {"%", eMod}},
}

type parser struct {
	toks  []token
	pos   int
	names []string
}

func (p *parser) is(text string) bool {
	t := p.toks[p.pos]
	return t.kind != tNum && t.kind != tEOF && t.text == text
}

func (p *parser) expect(text string) {
	if !p.is(text) {
		panic("expected " + text)
	}
	p.pos++
}

func (p *parser) slotOf(name string) int {
	for i, n := range p.names {
		if n == name {
			return i
		}
	}
	p.names = append(p.names, name)
	return len(p.names) - 1
}

func (p *parser) primary() *expr {
	t := p.toks[p.pos]
	switch t.kind {
	case tNum:
		p.pos++
		return &expr{kind: eNum, value: t.value}
	case tIdent:
		p.pos++
		return &expr{kind: eVar, value: int64(p.slotOf(t.text))}
	}
	p.expect("(")
	e := p.expr()
	p.expect(")")
	return e
}

func (p *parser) unary() *expr {
	if p.is("-") {
		p.pos++
		return &expr{kind: eNeg, l: p.unary()}
	}
	return p.primary()
}

func (p *parser) binary(level int) *expr {
	if level == len(levels) {
		return p.unary()
	}
	l := p.binary(level + 1)
	for {
		kind := -1
		for _, s := range levels[level] {
			if p.is(s.text) {
				kind = s.kind
			}
		}
		if kind < 0 {
			return l
		}
		p.pos++
		l = &expr{kind: kind, l: l, r: p.binary(level + 1)}
	}
}

func (p *parser) expr() *expr { return p.binary(0) }

func (p *parser) blockUntil(end string) []*stmt {
	var out []*stmt
	for !(end == "" && p.toks[p.pos].kind == tEOF || end != "" && p.is(end)) {
		out = append(out, p.stmt())
	}
	return out
}

func (p *parser) block() []*stmt {
	p.expect("{")
	b := p.blockUntil("}")
	p.expect("}")
	return b
}

func (p *parser) stmt() *stmt {
	if p.is("let") {
		p.pos++
	}
	s := &stmt{}
	switch {
	case p.is("while"):
		p.pos++
		p.expect("(")
		s.kind, s.e = sWhile, p.expr()
		p.expect(")")
		s.body = p.block()
	case p.is("if"):
		p.pos++
		p.expect("(")
		s.kind, s.e = sIf, p.expr()
		p.expect(")")
		s.body = p.block()
		if p.is("else") {
			p.pos++
			s.other = p.block()
		}
	case p.is("print"):
		p.pos++
		s.kind, s.e = sPrint, p.expr()
		p.expect(";")
	default:
		s.kind, s.slot = sAssign, p.slotOf(p.toks[p.pos].text)
		p.pos++
		p.expect("=")
		s.e = p.expr()
		p.expect(";")
	}
	return s
}

type interp struct {
	env []int64
	out strings.Builder
}

func b2i(b bool) int64 {
	if b {
		return 1
	}
	return 0
}

func (in *interp) eval(e *expr) int64 {
	switch e.kind {
	case eNum:
		return e.value
	case eVar:
		return in.env[e.value]
	case eNeg:
		return -in.eval(e.l)
	case eAnd:
		return b2i(in.eval(e.l) != 0 && in.eval(e.r) != 0)
	case eOr:
		return b2i(in.eval(e.l) != 0 || in.eval(e.r) != 0)
	}
	a, b := in.eval(e.l), in.eval(e.r)
	switch e.kind {
	case eAdd:
		return a + b
	case eSub:
		return a - b
	case eMul:
		return a * b
	case eDiv:
		return a / b
	case eMod:
		return a % b
	case eLt:
		return b2i(a < b)
	case eLe:
		return b2i(a <= b)
	case eGt:
		return b2i(a > b)
	case eGe:
		return b2i(a >= b)
	case eEq:
		return b2i(a == b)
	default:
		return b2i(a != b)
	}
}

func (in *interp) execBlock(b []*stmt) {
	for _, s := range b {
		in.exec(s)
	}
}

func (in *interp) exec(s *stmt) {
	switch s.kind {
	case sAssign:
		in.env[s.slot] = in.eval(s.e)
	case sWhile:
		for in.eval(s.e) != 0 {
			in.execBlock(s.body)
		}
	case sIf:
		if in.eval(s.e) != 0 {
			in.execBlock(s.body)
		} else {
			in.execBlock(s.other)
		}
	case sPrint:
		fmt.Fprintf(&in.out, "%d\n", in.eval(s.e))
	}
}

func main() {
	p := &parser{toks: lex(source)}
	program := p.blockUntil("")
	in := &interp{env: make([]int64, len(p.names))}
	in.execBlock(program)
	os.Stdout.WriteString(in.out.String())
}
