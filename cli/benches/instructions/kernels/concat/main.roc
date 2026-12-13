# concat: append "ab" to a growing string 3,000,000 times.

main! = |args| {
	zero = args.len() // 1000
	var $s = ""
	for _ in 0.U64.until(3000000 + zero) {
		$s = $s.concat("ab")
	}
	echo!("${Str.count_utf8_bytes($s).to_str()}\n")
	Ok({})
}
