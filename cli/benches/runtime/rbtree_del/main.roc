# rbtree_del from Roc's benchmarks (rbtree-del): insert 4,200,000 keys into a
# red-black tree, delete every 4th step's key with rebalancing, then count the
# true values.

Color : [Red, Black]

Tree := [Leaf, Node(Color, Tree, I64, Bool, Tree)]

make_map : I64 -> Tree
make_map = |n| make_map_help(n, n, Leaf)

make_map_help : I64, I64, Tree -> Tree
make_map_help = |total, n, m|
	if n == 0 {
		m
	} else {
		n1 = n - 1
		t1 = insert(m, n, n.is_multiple_of(10))
		key = n1 + ((total - n1) // 5)
		t2 = if n.is_multiple_of(4) delete(t1, key) else t1
		make_map_help(total, n1, t2)
	}

fold : (I64, Bool, a -> a), Tree, a -> a
fold = |f, tree, b|
	match tree {
		Leaf => b
		Node(_, l, k, v, r) => fold(f, r, f(k, v, fold(f, l, b)))
	}

insert : Tree, I64, Bool -> Tree
insert = |t, k, v| if is_red(t) set_black(ins(t, k, v)) else ins(t, k, v)

set_black : Tree -> Tree
set_black = |tree|
	match tree {
		Node(_, l, k, v, r) => Node(Black, l, k, v, r)
		_ => tree
	}

is_red : Tree -> Bool
is_red = |tree|
	match tree {
		Node(Red, _, _, _, _) => True
		_ => False
	}

ins : Tree, I64, Bool -> Tree
ins = |tree, kx, vx|
	match tree {
		Leaf => Node(Red, Leaf, kx, vx, Leaf)
		Node(Red, a, ky, vy, b) =>
			match kx.order_relative_to(ky) {
				Before => Node(Red, ins(a, kx, vx), ky, vy, b)
				After => Node(Red, a, ky, vy, ins(b, kx, vx))
				Same => Node(Red, a, ky, vy, ins(b, kx, vx))
			}
		Node(Black, a, ky, vy, b) =>
			match kx.order_relative_to(ky) {
				Before =>
					if is_red(a)
						balance_left(ins(a, kx, vx), ky, vy, b)
					else
						Node(Black, ins(a, kx, vx), ky, vy, b)
				After =>
					if is_red(b)
						balance_right(a, ky, vy, ins(b, kx, vx))
					else
						Node(Black, a, ky, vy, ins(b, kx, vx))
				Same => Node(Black, a, kx, vx, b)
			}
	}

balance_left : Tree, I64, Bool, Tree -> Tree
balance_left = |l, k, v, r|
	match l {
		Leaf => Leaf
		Node(_, Node(Red, lx, kx, vx, rx), ky, vy, ry) =>
			Node(Red, Node(Black, lx, kx, vx, rx), ky, vy, Node(Black, ry, k, v, r))
		Node(_, ly, ky, vy, Node(Red, lx, kx, vx, rx)) =>
			Node(Red, Node(Black, ly, ky, vy, lx), kx, vx, Node(Black, rx, k, v, r))
		Node(_, lx, kx, vx, rx) =>
			Node(Black, Node(Red, lx, kx, vx, rx), k, v, r)
	}

balance_right : Tree, I64, Bool, Tree -> Tree
balance_right = |l, k, v, r|
	match r {
		Leaf => Leaf
		Node(_, Node(Red, lx, kx, vx, rx), ky, vy, ry) =>
			Node(Red, Node(Black, l, k, v, lx), kx, vx, Node(Black, rx, ky, vy, ry))
		Node(_, lx, kx, vx, Node(Red, ly, ky, vy, ry)) =>
			Node(Red, Node(Black, l, k, v, lx), kx, vx, Node(Black, ly, ky, vy, ry))
		Node(_, lx, kx, vx, rx) =>
			Node(Black, l, k, v, Node(Red, lx, kx, vx, rx))
	}

is_black : Color -> Bool
is_black = |c|
	match c {
		Black => True
		Red => False
	}

set_red : Tree -> Tree
set_red = |t|
	match t {
		Node(_, l, k, v, r) => Node(Red, l, k, v, r)
		_ => t
	}

make_black : Tree -> (Tree, Bool)
make_black = |t|
	match t {
		Node(Red, l, k, v, r) => (Node(Black, l, k, v, r), False)
		_ => (t, True)
	}

rebalance_left : Color, Tree, I64, Bool, Tree -> (Tree, Bool)
rebalance_left = |c, l, k, v, r|
	match l {
		Node(Black, _, _, _, _) => (balance_left(set_red(l), k, v, r), is_black(c))
		Node(Red, lx, kx, vx, rx) => (Node(Black, lx, kx, vx, balance_left(set_red(rx), k, v, r)), False)
		_ => crash "unreachable"
	}

rebalance_right : Color, Tree, I64, Bool, Tree -> (Tree, Bool)
rebalance_right = |c, l, k, v, r|
	match r {
		Node(Black, _, _, _, _) => (balance_right(l, k, v, set_red(r)), is_black(c))
		Node(Red, lx, kx, vx, rx) => (Node(Black, balance_right(l, k, v, set_red(lx)), kx, vx, rx), False)
		_ => crash "unreachable"
	}

del_min : Tree -> ((Tree, Bool), I64, Bool)
del_min = |t|
	match t {
		Node(Black, Leaf, k, v, r) =>
			match r {
				Leaf => ((Leaf, True), k, v)
				_ => ((set_black(r), False), k, v)
			}
		Node(Red, Leaf, k, v, r) => ((r, False), k, v)
		Node(c, l, k, v, r) =>
			match del_min(l) {
				((lx, True), kx, vx) => (rebalance_right(c, lx, k, v, r), kx, vx)
				((lx, False), kx, vx) => ((Node(c, lx, k, v, r), False), kx, vx)
			}
		Leaf => ((t, False), 0, False)
	}

delete : Tree, I64 -> Tree
delete = |t, k| {
	(tx, _) = del(t, k)
	set_black(tx)
}

del : Tree, I64 -> (Tree, Bool)
del = |t, k|
	match t {
		Leaf => (Leaf, False)
		Node(cx, lx, kx, vx, rx) =>
			if k < kx {
				match del(lx, k) {
					(ly, True) => rebalance_right(cx, ly, kx, vx, rx)
					(ly, False) => (Node(cx, ly, kx, vx, rx), False)
				}
			} else if k > kx {
				match del(rx, k) {
					(ry, True) => rebalance_left(cx, lx, kx, vx, ry)
					(ry, False) => (Node(cx, lx, kx, vx, ry), False)
				}
			} else {
				match rx {
					Leaf => if is_black(cx) make_black(lx) else (lx, False)
					Node(_, _, _, _, _) =>
						match del_min(rx) {
							((ry, True), ky, vy) => rebalance_left(cx, lx, ky, vy, ry)
							((ry, False), ky, vy) => (Node(cx, lx, ky, vy, ry), False)
						}
				}
			}
	}

main! = |args| {
	zero = (args.len() // 1000).to_i64_wrap()
	val = fold(|_, v, r| if v r + 1 else r, make_map(4200000 + zero), 0.I64)
	echo!("${val.to_str()}\n")
	Ok({})
}
