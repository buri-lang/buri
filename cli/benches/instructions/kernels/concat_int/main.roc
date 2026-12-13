# concat_int: append the decimal form of 0..999,999 to a growing string.

main! = |args| {
	zero = (args.len() // 1000).to_i64_wrap()
	var $s = ""
	for i in 0.I64.until(1000000 + zero) {
		$s = $s.concat(i.to_str())
	}
	echo!("${Str.count_utf8_bytes($s).to_str()}\n")
	Ok({})
}
