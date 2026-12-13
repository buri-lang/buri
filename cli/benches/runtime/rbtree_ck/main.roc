# rbtree_ck from Roc's benchmarks (Koka's rbtree-ck): insert 1,000,000 keys
# into a persistent red-black tree, keeping every 5th version alive, then
# count the true values in the final tree.

ConsList(a) := [Nil, Cons(a, ConsList(a))]

make_map : I64, I64 -> ConsList(Tree)
make_map = |freq, n| make_map_help(freq, n, Leaf, Nil)

make_map_help : I64, I64, Tree, ConsList(Tree) -> ConsList(Tree)
make_map_help = |freq, n, m, acc|
	if n == 0 {
		Cons(m, acc)
	} else {
		m1 = insert(m, n, n % 10 == 0)
		x = if n % freq == 0 Cons(m1, acc) else acc
		make_map_help(freq, n - 1, m1, x)
	}

main! = |args| {
	zero = (args.len() // 1000).to_i64_wrap()
	match make_map(5, 1000000 + zero) {
		Cons(head, _) => {
			val = fold(|_, v, r| if v r + 1 else r, head, 0.I64)
			echo!("${val.to_str()}\n")
		}
		Nil => echo!("fail\n")
	}
	Ok({})
}

Color : [Red, Black]

Tree := [Leaf, Node(Color, Tree, I64, Bool, Tree)]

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
			if kx < ky
				Node(Red, ins(a, kx, vx), ky, vy, b)
			else if ky < kx
				Node(Red, a, ky, vy, ins(b, kx, vx))
			else
				Node(Red, a, ky, vy, ins(b, kx, vx))
		Node(Black, a, ky, vy, b) =>
			if kx < ky {
				if is_red(a)
					balance1(Node(Black, Leaf, ky, vy, b), ins(a, kx, vx))
				else
					Node(Black, ins(a, kx, vx), ky, vy, b)
			} else if ky < kx {
				if is_red(b)
					balance2(Node(Black, a, ky, vy, Leaf), ins(b, kx, vx))
				else
					Node(Black, a, ky, vy, ins(b, kx, vx))
			} else
				Node(Black, a, kx, vx, b)
	}

balance1 : Tree, Tree -> Tree
balance1 = |tree1, tree2|
	match tree1 {
		Leaf => Leaf
		Node(_, _, kv, vv, t) =>
			match tree2 {
				Node(_, Node(Red, l, kx, vx, r1), ky, vy, r2) =>
					Node(Red, Node(Black, l, kx, vx, r1), ky, vy, Node(Black, r2, kv, vv, t))
				Node(_, l1, ky, vy, Node(Red, l2, kx, vx, r)) =>
					Node(Red, Node(Black, l1, ky, vy, l2), kx, vx, Node(Black, r, kv, vv, t))
				Node(_, l, ky, vy, r) =>
					Node(Black, Node(Red, l, ky, vy, r), kv, vv, t)
				Leaf => Leaf
			}
	}

balance2 : Tree, Tree -> Tree
balance2 = |tree1, tree2|
	match tree1 {
		Leaf => Leaf
		Node(_, t, kv, vv, _) =>
			match tree2 {
				Node(_, Node(Red, l, kx1, vx1, r1), ky, vy, r2) =>
					Node(Red, Node(Black, t, kv, vv, l), kx1, vx1, Node(Black, r1, ky, vy, r2))
				Node(_, l1, ky, vy, Node(Red, l2, kx2, vx2, r2)) =>
					Node(Red, Node(Black, t, kv, vv, l1), ky, vy, Node(Black, l2, kx2, vx2, r2))
				Node(_, l, ky, vy, r) =>
					Node(Black, t, kv, vv, Node(Red, l, ky, vy, r))
				Leaf => Leaf
			}
	}
