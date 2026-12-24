// Makes and frees many small values.
enum Tree {
    Leaf,
    Node(Box<Tree>, Box<Tree>),
}

impl Tree {
    fn count(&self) -> i64 {
        match self {
            Tree::Leaf => 1,
            Tree::Node(left, right) => left.count() + right.count() + 1,
        }
    }
}

fn build(depth: i64) -> Tree {
    if depth == 0 {
        Tree::Leaf
    } else {
        Tree::Node(Box::new(build(depth - 1)), Box::new(build(depth - 1)))
    }
}

fn main() {
    let mut total = 0;
    for _ in 0..40 {
        total += build(18).count();
    }
    println!("{total}");
}
