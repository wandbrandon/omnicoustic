//! libc++'s `std::sort` (the introsort of libc++ 16 and later) of indices
//! under a comparator `first(a, b)` ("a sorts before b"), as libc++
//! instantiates it for comparators that are not plain `std::less`: the
//! dedicated networks for two to five elements, insertion sort below 24
//! (guarded only in the leftmost part), the median of three (the ninther
//! above 128) as pivot, partitions with the equal elements on the right
//! (or on the left when the pivot equals the element before the part),
//! the insertion-sort shortcut after an already partitioned pass, and heap
//! sort once the depth 2·⌊log2 n⌋ is spent. It is not stable: indices that
//! compare equal end in the order these steps leave them.

/// Sorts `order` in place as libc++'s `std::sort(begin, end, first)`.
pub fn libcxx_sort(order: &mut [usize], first: impl Fn(usize, usize) -> bool) {
    let n = order.len();
    let depth = if n == 0 { 0 } else { 2 * (usize::BITS - 1 - n.leading_zeros()) as usize };
    introsort(order, 0, n, &first, depth, true);
}

fn sort3(o: &mut [usize], x: usize, y: usize, z: usize, first: &impl Fn(usize, usize) -> bool) {
    if !first(o[y], o[x]) {
        if !first(o[z], o[y]) {
            return;
        }
        o.swap(y, z);
        if first(o[y], o[x]) {
            o.swap(x, y);
        }
        return;
    }
    if first(o[z], o[y]) {
        o.swap(x, z);
        return;
    }
    o.swap(x, y);
    if first(o[z], o[y]) {
        o.swap(y, z);
    }
}

fn sort4(o: &mut [usize], a: usize, first: &impl Fn(usize, usize) -> bool) {
    sort3(o, a, a + 1, a + 2, first);
    if first(o[a + 3], o[a + 2]) {
        o.swap(a + 2, a + 3);
        if first(o[a + 2], o[a + 1]) {
            o.swap(a + 1, a + 2);
            if first(o[a + 1], o[a]) {
                o.swap(a, a + 1);
            }
        }
    }
}

fn sort5(o: &mut [usize], a: usize, first: &impl Fn(usize, usize) -> bool) {
    sort4(o, a, first);
    if first(o[a + 4], o[a + 3]) {
        o.swap(a + 3, a + 4);
        if first(o[a + 3], o[a + 2]) {
            o.swap(a + 2, a + 3);
            if first(o[a + 2], o[a + 1]) {
                o.swap(a + 1, a + 2);
                if first(o[a + 1], o[a]) {
                    o.swap(a, a + 1);
                }
            }
        }
    }
}

/// The networks for parts of two to five elements; false for any other
/// length.
fn small(o: &mut [usize], a: usize, b: usize, first: &impl Fn(usize, usize) -> bool) -> bool {
    match b - a {
        0 | 1 => {}
        2 => {
            if first(o[b - 1], o[a]) {
                o.swap(a, b - 1);
            }
        }
        3 => sort3(o, a, a + 1, b - 1, first),
        4 => sort4(o, a, first),
        5 => sort5(o, a, first),
        _ => return false,
    }
    true
}

/// `__insertion_sort` (`guarded`, the leftmost part) or
/// `__insertion_sort_unguarded` (an element not after any of the part
/// precedes it).
fn insertion(o: &mut [usize], a: usize, b: usize, guarded: bool, first: &impl Fn(usize, usize) -> bool) {
    for i in a + 1..b {
        if first(o[i], o[i - 1]) {
            let t = o[i];
            let mut j = i;
            loop {
                o[j] = o[j - 1];
                j -= 1;
                if (guarded && j == a) || !first(t, o[j - 1]) {
                    break;
                }
            }
            o[j] = t;
        }
    }
}

/// `__insertion_sort_incomplete`: sorts the part unless more than eight
/// elements had to move; true when it is sorted.
fn insertion_incomplete(o: &mut [usize], a: usize, b: usize, first: &impl Fn(usize, usize) -> bool) -> bool {
    if small(o, a, b, first) {
        return true;
    }
    sort3(o, a, a + 1, a + 2, first);
    let mut moved = 0;
    for i in a + 3..b {
        if first(o[i], o[i - 1]) {
            let t = o[i];
            let mut j = i;
            loop {
                o[j] = o[j - 1];
                j -= 1;
                if j == a || !first(t, o[j - 1]) {
                    break;
                }
            }
            o[j] = t;
            moved += 1;
            if moved == 8 {
                return i + 1 == b;
            }
        }
    }
    true
}

/// `__partition_with_equals_on_right` around the pivot at `a`: its final
/// position and whether the part was already partitioned.
fn partition_right(o: &mut [usize], a: usize, b: usize, first: &impl Fn(usize, usize) -> bool) -> (usize, bool) {
    let pivot = o[a];
    let mut f = a + 1;
    while first(o[f], pivot) {
        f += 1;
    }
    let mut l = b;
    if f == a + 1 {
        while f < l {
            l -= 1;
            if first(o[l], pivot) {
                break;
            }
        }
    } else {
        loop {
            l -= 1;
            if first(o[l], pivot) {
                break;
            }
        }
    }
    let done = f >= l;
    while f < l {
        o.swap(f, l);
        f += 1;
        while first(o[f], pivot) {
            f += 1;
        }
        l -= 1;
        while !first(o[l], pivot) {
            l -= 1;
        }
    }
    let p = f - 1;
    if p != a {
        o[a] = o[p];
    }
    o[p] = pivot;
    (p, done)
}

/// `__partition_with_equals_on_left` around the pivot at `a`: the start of
/// the part after the elements equal to it.
fn partition_left(o: &mut [usize], a: usize, b: usize, first: &impl Fn(usize, usize) -> bool) -> usize {
    let pivot = o[a];
    let mut f = a;
    if first(pivot, o[b - 1]) {
        loop {
            f += 1;
            if first(pivot, o[f]) {
                break;
            }
        }
    } else {
        loop {
            f += 1;
            if !(f < b && !first(pivot, o[f])) {
                break;
            }
        }
    }
    let mut l = b;
    if f < l {
        loop {
            l -= 1;
            if !first(pivot, o[l]) {
                break;
            }
        }
    }
    while f < l {
        o.swap(f, l);
        loop {
            f += 1;
            if first(pivot, o[f]) {
                break;
            }
        }
        loop {
            l -= 1;
            if !first(pivot, o[l]) {
                break;
            }
        }
    }
    let p = f - 1;
    if p != a {
        o[a] = o[p];
    }
    o[p] = pivot;
    f
}

/// `__sift_down` of the heap `o[a..a + len]` from `start`.
fn sift_down(o: &mut [usize], a: usize, len: usize, start: usize, first: &impl Fn(usize, usize) -> bool) {
    let mut child = start - a;
    if len < 2 || (len - 2) / 2 < child {
        return;
    }
    child = 2 * child + 1;
    let mut ci = a + child;
    if child + 1 < len && first(o[ci], o[ci + 1]) {
        ci += 1;
        child += 1;
    }
    if first(o[ci], o[start]) {
        return;
    }
    let top = o[start];
    let mut s = start;
    loop {
        o[s] = o[ci];
        s = ci;
        if (len - 2) / 2 < child {
            break;
        }
        child = 2 * child + 1;
        ci = a + child;
        if child + 1 < len && first(o[ci], o[ci + 1]) {
            ci += 1;
            child += 1;
        }
        if first(o[ci], top) {
            break;
        }
    }
    o[s] = top;
}

/// `__partial_sort(a, b, b)`: `make_heap`, then `sort_heap` (each
/// `__pop_heap` a Floyd sift-down and a sift-up).
fn heap_sort(o: &mut [usize], a: usize, b: usize, first: &impl Fn(usize, usize) -> bool) {
    let len = b - a;
    if len > 1 {
        for s in (0..=(len - 2) / 2).rev() {
            sift_down(o, a, len, a + s, first);
        }
    }
    let mut last = b;
    for n in (2..=len).rev() {
        let top = o[a];
        let mut hole = a;
        let mut child = 0;
        loop {
            let mut ci = hole + child + 1;
            child = 2 * child + 1;
            if child + 1 < n && first(o[ci], o[ci + 1]) {
                ci += 1;
                child += 1;
            }
            o[hole] = o[ci];
            hole = ci;
            if child > (n - 2) / 2 {
                break;
            }
        }
        last -= 1;
        if hole == last {
            o[hole] = top;
        } else {
            o[hole] = o[last];
            o[last] = top;
            let mut h = hole + 1;
            let mut k = h - a;
            if k > 1 {
                k = (k - 2) / 2;
                let mut p = a + k;
                h -= 1;
                if first(o[p], o[h]) {
                    let t = o[h];
                    loop {
                        o[h] = o[p];
                        h = p;
                        if k == 0 {
                            break;
                        }
                        k = (k - 1) / 2;
                        p = a + k;
                        if !first(o[p], t) {
                            break;
                        }
                    }
                    o[h] = t;
                }
            }
        }
    }
}

fn introsort(
    o: &mut [usize],
    mut a: usize,
    b0: usize,
    first: &impl Fn(usize, usize) -> bool,
    mut depth: usize,
    mut leftmost: bool,
) {
    let mut b = b0;
    loop {
        if small(o, a, b, first) {
            return;
        }
        let len = b - a;
        if len < 24 {
            insertion(o, a, b, leftmost, first);
            return;
        }
        if depth == 0 {
            heap_sort(o, a, b, first);
            return;
        }
        depth -= 1;
        let half = len / 2;
        if len > 128 {
            sort3(o, a, a + half, b - 1, first);
            sort3(o, a + 1, a + half - 1, b - 2, first);
            sort3(o, a + 2, a + half + 1, b - 3, first);
            sort3(o, a + half - 1, a + half, a + half + 1, first);
            o.swap(a, a + half);
        } else {
            sort3(o, a + half, a, b - 1, first);
        }
        if !leftmost && !first(o[a - 1], o[a]) {
            a = partition_left(o, a, b, first);
            continue;
        }
        let (p, done) = partition_right(o, a, b, first);
        if done {
            let left = insertion_incomplete(o, a, p, first);
            if insertion_incomplete(o, p + 1, b, first) {
                if left {
                    return;
                }
                b = p;
                continue;
            } else if left {
                a = p + 1;
                continue;
            }
        }
        introsort(o, a, p, first, depth, leftmost);
        leftmost = false;
        a = p + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sorts like a total order, for every length through the paths
    /// (networks, insertion, partitions, the ninther).
    #[test]
    fn sorts() {
        let mut s = 0x1234_5678u32;
        for n in 0..400 {
            let keys: Vec<u32> = (0..n)
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    s % 50
                })
                .collect();
            let mut o: Vec<usize> = (0..n).collect();
            libcxx_sort(&mut o, |x, y| keys[x] < keys[y]);
            assert!(o.windows(2).all(|w| keys[w[0]] <= keys[w[1]]), "n {n}");
            let mut seen = o.clone();
            seen.sort();
            assert_eq!(seen, (0..n).collect::<Vec<_>>());
        }
    }

    /// The heap-sort fallback.
    #[test]
    fn heap_sort_sorts() {
        let keys: Vec<u32> = (0..300).map(|i| (i * 7919) % 101).collect();
        let mut o: Vec<usize> = (0..300).collect();
        heap_sort(&mut o, 0, 300, &|x: usize, y: usize| keys[x] < keys[y]);
        assert!(o.windows(2).all(|w| keys[w[0]] <= keys[w[1]]));
    }
}
