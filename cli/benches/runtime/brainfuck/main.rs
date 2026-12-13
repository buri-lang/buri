// kostya/benchmarks bf/bench.b
const SOURCE: &str = ">++[<+++++++++++++>-]<[[>+>+<<-]>[<+>-]++++++++[>++++++++<-]>.[-]<<>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[-]<-]<-]<-]<-]<-]<-]<-]++++++++++.";

enum Op {
    Add(u8),
    Move(isize),
    Open(usize),
    Close(usize),
    Out,
}

fn compile(source: &str) -> Vec<Op> {
    let mut ops: Vec<Op> = Vec::new();
    let mut stack = Vec::new();
    for c in source.bytes() {
        match c {
            b'+' | b'-' => {
                let d: u8 = if c == b'+' { 1 } else { 255 };
                if let Some(Op::Add(n)) = ops.last_mut() {
                    *n = n.wrapping_add(d);
                } else {
                    ops.push(Op::Add(d));
                }
            }
            b'>' | b'<' => {
                let d = if c == b'>' { 1 } else { -1 };
                if let Some(Op::Move(n)) = ops.last_mut() {
                    *n += d;
                } else {
                    ops.push(Op::Move(d));
                }
            }
            b'[' => {
                stack.push(ops.len());
                ops.push(Op::Open(0));
            }
            b']' => {
                let open = stack.pop().unwrap();
                let here = ops.len();
                ops[open] = Op::Open(here);
                ops.push(Op::Close(open));
            }
            b'.' => ops.push(Op::Out),
            _ => {}
        }
    }
    ops
}

fn main() {
    let ops = compile(SOURCE);
    let mut tape = vec![0u8; 30000];
    let mut out = Vec::new();
    let mut ptr: usize = 0;
    let mut pc = 0;
    while pc < ops.len() {
        match ops[pc] {
            Op::Add(n) => tape[ptr] = tape[ptr].wrapping_add(n),
            Op::Move(d) => ptr = ptr.wrapping_add_signed(d),
            Op::Open(t) => {
                if tape[ptr] == 0 {
                    pc = t;
                }
            }
            Op::Close(t) => {
                if tape[ptr] != 0 {
                    pc = t;
                }
            }
            Op::Out => out.push(tape[ptr]),
        }
        pc += 1;
    }
    print!("{}", String::from_utf8(out).unwrap());
}
