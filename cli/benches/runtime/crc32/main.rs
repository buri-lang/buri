struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

fn make_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    for n in 0..256u32 {
        let mut c = n;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
        }
        table[n as usize] = c;
    }
    table
}

fn crc32(table: &[u32; 256], buf: &[u8]) -> u32 {
    let mut c = 0xFFFFFFFFu32;
    for &b in buf {
        c = table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFFFFFF
}

fn main() {
    let len = 16 * 1024 * 1024;
    let mut rng = Rng(42);
    let mut buf: Vec<u8> = (0..len).map(|_| (rng.next() & 0xFF) as u8).collect();
    let table = make_table();
    let mut acc = 0u32;
    for pass in 0..25 {
        buf[pass * 7919] ^= 1;
        let c = crc32(&table, &buf);
        acc = (acc ^ c).wrapping_mul(16777619);
    }
    println!("{} {}", crc32(&table, &buf), acc);
}
