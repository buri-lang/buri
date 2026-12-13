# crc32: table-driven CRC-32 (IEEE) over a 16 MiB generated buffer, 25 passes
# with one byte flipped between passes, then once more.

make_table : {} -> List(U32)
make_table = |{}| {
	var $table = List.with_capacity(256)
	for n in 0.U32.until(256) {
		var $c = n
		for _ in 0.U32.until(8) {
			$c = if $c.bitwise_and(1) != 0 0xEDB88320.U32.bitwise_xor($c.shr_zf_wrap(1)) else $c.shr_zf_wrap(1)
		}
		$table = $table.append($c)
	}
	$table
}

crc32 : List(U32), List(U8) -> U32
crc32 = |table, buf| {
	var $c = 0xFFFFFFFF.U32
	for byte in buf {
		$c = (table.get($c.bitwise_xor(byte.to_u32()).bitwise_and(0xFF).to_u64()) ?? 0).bitwise_xor($c.shr_zf_wrap(8))
	}
	$c.bitwise_xor(0xFFFFFFFF)
}

main! = |args| {
	len = 16 * 1024 * 1024 + args.len() // 1000
	var $seed = 42.I64
	var $buf = List.with_capacity(len)
	for _ in 0.U64.until(len) {
		$seed = $seed * 48271 % 2147483647
		$buf = $buf.append($seed.bitwise_and(0xFF).to_u8_wrap())
	}
	table = make_table({})
	var $acc = 0.U32
	for pass in 0.U64.until(25) {
		i = pass * 7919
		$buf = $buf.set(i, ($buf.get(i) ?? 0).bitwise_xor(1)) ?? []
		c = crc32(table, $buf)
		$acc = $acc.bitwise_xor(c).times_wrap(16777619)
	}
	echo!("${crc32(table, $buf).to_str()} ${$acc.to_str()}\n")
	Ok({})
}
