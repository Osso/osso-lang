// Filters, sorts and groups records.
use std::cmp::Reverse;
use std::collections::HashMap;

struct Order {
    id: i64,
    customer: String,
    amount: i64,
    paid: bool,
}

fn main() {
    let mut seed: i64 = 7;
    let mut orders = Vec::new();
    for id in 0..500_000 {
        seed = (seed * 1103515245 + 12345) % 2147483648;
        let customer = format!("customer {}", seed / 64 % 1000);
        orders.push(Order { id, customer, amount: seed / 16 % 10_000, paid: seed / 8 % 3 != 0 });
    }
    let mut paid: Vec<&Order> = orders.iter().filter(|o| o.paid).collect();
    paid.sort_by_key(|o| (Reverse(o.amount), o.id));
    let mut groups: HashMap<&str, Vec<&Order>> = HashMap::new();
    for order in &paid {
        groups.entry(&order.customer).or_default().push(order);
    }
    println!("{} {} {}", paid.len(), paid[0].id, groups.len());
    let mut totals: Vec<(&str, i64)> =
        groups.iter().map(|(name, list)| (*name, list.iter().map(|o| o.amount).sum())).collect();
    totals.sort_by_key(|(name, total)| (Reverse(*total), *name));
    for (name, total) in totals.iter().take(3) {
        println!("{name} {total}");
    }
}
