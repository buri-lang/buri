const HALT: i64 = 0;
const PUSH: i64 = 1;
const LOAD: i64 = 2;
const STORE: i64 = 3;
const ADD: i64 = 4;
const SUB: i64 = 5;
const MUL: i64 = 6;
const MOD: i64 = 7;
const LT: i64 = 8;
const JMP: i64 = 9;
const JZ: i64 = 10;
const CALL: i64 = 11;
const RET: i64 = 12;

// fib(32), recursive: main at 0, fib at 6
const FIB: &[i64] = &[1, 32, 11, 6, 1, 0, 2, 0, 1, 2, 8, 10, 16, 2, 0, 12, 2, 0, 1, 1, 5, 11, 6, 1, 2, 0, 1, 2, 5, 11, 6, 1, 4, 12];
// sum of i*i % 7 for i below 30,000,000
const LOOP: &[i64] = &[1, 0, 1, 0, 2, 0, 1, 30000000, 8, 10, 33, 2, 1, 2, 0, 2, 0, 6, 1, 7, 7, 4, 3, 1, 2, 0, 1, 1, 4, 3, 0, 9, 4, 2, 1, 0];

fn run(code: &[i64]) -> i64 {
    let mut stack: Vec<i64> = Vec::with_capacity(65536);
    let mut frames: Vec<(usize, usize)> = Vec::with_capacity(65536);
    let mut fp = 0usize;
    let mut pc = 0usize;
    loop {
        match code[pc] {
            HALT => return *stack.last().unwrap(),
            PUSH => {
                stack.push(code[pc + 1]);
                pc += 2;
            }
            LOAD => {
                stack.push(stack[fp + code[pc + 1] as usize]);
                pc += 2;
            }
            STORE => {
                let v = stack.pop().unwrap();
                stack[fp + code[pc + 1] as usize] = v;
                pc += 2;
            }
            ADD | SUB | MUL | MOD | LT => {
                let b = stack.pop().unwrap();
                let a = stack.pop().unwrap();
                stack.push(match code[pc] {
                    ADD => a + b,
                    SUB => a - b,
                    MUL => a * b,
                    MOD => a % b,
                    _ => (a < b) as i64,
                });
                pc += 1;
            }
            JMP => pc = code[pc + 1] as usize,
            JZ => {
                pc = if stack.pop().unwrap() == 0 { code[pc + 1] as usize } else { pc + 2 };
            }
            CALL => {
                frames.push((pc + 3, fp));
                fp = stack.len() - code[pc + 2] as usize;
                pc = code[pc + 1] as usize;
            }
            RET => {
                let v = stack.pop().unwrap();
                stack.truncate(fp);
                let (ret, old_fp) = frames.pop().unwrap();
                pc = ret;
                fp = old_fp;
                stack.push(v);
            }
            op => panic!("bad opcode {op}"),
        }
    }
}

fn main() {
    println!("{}", run(FIB));
    println!("{}", run(LOOP));
}
