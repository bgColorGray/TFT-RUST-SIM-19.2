//! Marginalize the simulator's finite matchings. No player profile or learned state.
use super::*;
fn enumerate(mask: u16, pairs: &mut Vec<(usize, usize)>, all: &mut Vec<Vec<(usize, usize)>>) {
    if mask == 0 {
        all.push(pairs.clone());
        return;
    }
    let i = mask.trailing_zeros() as usize;
    let rest = mask ^ (1 << i);
    for j in i + 1..8 {
        if rest & (1 << j) != 0 {
            pairs.push((i, j));
            enumerate(rest ^ (1 << j), pairs, all);
            pairs.pop();
        }
    }
}

// Index 0 = home, 1..n = alive opponents, n = optional ghost slot.
pub(super) fn predict(v: &Value, rs: &mut [Rival], rules: &Rules) -> Result<(), String> {
    let n = rs.len() + 1;
    let index = |v: &Value| -> Result<usize, String> {
        let id = v.as_str().ok_or("expected player id")?;
        if id == "@home" {
            return Ok(0);
        }
        rs.iter()
            .position(|r| r.id == id)
            .map(|i| i + 1)
            .ok_or_else(|| format!("unknown player {id}"))
    };
    let mut score = [[rules.max_score; 8]; 8];
    let mut seen = HashSet::new();
    for pair in v.as_array().ok_or("last_met must be a list")? {
        if pair.as_array().map(Vec::len) != Some(3) {
            return Err("expected [player,opponent,rounds_ago]".into());
        }
        let i = index(&pair[0])?;
        let j = if pair[1] == "@ghost" && n % 2 == 1 {
            n
        } else {
            index(&pair[1])?
        };
        let ago = pair[2]
            .as_u64()
            .filter(|x| *x > 0 && *x <= 1000)
            .ok_or("invalid rounds_ago")?;
        if i == j || !seen.insert((i.min(j), i.max(j))) {
            return Err("invalid or repeated pairing".into());
        }
        score[i][j] = rules.matchup.eval(ago as f64) as f64;
        score[j][i] = score[i][j];
    }
    let cap = rules.min_score.max(rules.max_score - (8 - n) as f64);
    for row in &mut score[..n] {
        for x in &mut row[..n] {
            *x = x.min(cap)
        }
    }
    let mut all = Vec::new();
    enumerate((1 << (n + n % 2)) - 1, &mut vec![], &mut all);
    let mut best = (f64::NEG_INFINITY, 0i32);
    let mut mass = [0.; 8];
    for pairs in all {
        let mut key = (0., 0);
        for &(i, j) in &pairs {
            key.0 += score[i][j];
            key.1 -= i32::from(score[i][j] == 1.)
        }
        if key < best {
            continue;
        }
        if key > best {
            best = key;
            mass.fill(0.)
        }
        let opponent = pairs[0].1;
        if opponent == n {
            let high = score[0][1..n]
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max);
            let ties = score[0][1..n].iter().filter(|&&x| x == high).count();
            for j in 1..n {
                if score[0][j] == high {
                    mass[j] += 1. / ties as f64
                }
            }
        } else {
            mass[opponent] += 1.
        }
    }
    for (i, r) in rs.iter_mut().enumerate() {
        r.weight = mass[i + 1]
    }
    Ok(())
}

// Match duplicate units deterministically. Only coordinates survive a new round.
pub(super) fn transfer(old: &Spec, s: &Spec, p: &Pos) -> Pos {
    let mut used = HashSet::new();
    let mut out = [0u8; 28];
    let mut cells = HashSet::new();
    let mut missing = vec![];
    for (i, u) in s.home_base.iter().enumerate() {
        if let Some((k, _)) = old
            .home_base
            .iter()
            .enumerate()
            .filter(|(k, a)| !used.contains(k) && a.0 == u.0)
            .max_by_key(|(_, a)| (a.3 == u.3, a.1 == u.1, a.2 == u.2))
        {
            used.insert(k);
            out[i] = p[k];
            cells.insert(p[k]);
        } else {
            missing.push(i)
        }
    }
    let base = layout(&s.home_base);
    for i in missing {
        let free = std::iter::once(base[i])
            .chain(0..28)
            .find(|c| !cells.contains(c))
            .unwrap();
        out[i] = free;
        cells.insert(free);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup(n: usize) -> (Value, Rules) {
        let mut v = super::super::tests::request();
        let o = v["opponents"][0].clone();
        v["opponents"] = Value::Array(
            (0..n)
                .map(|i| {
                    let mut r = o.clone();
                    r["id"] = json!(format!("r{i}"));
                    r
                })
                .collect(),
        );
        (v, Rules::load_default())
    }
    #[test]
    fn symmetry_and_exact_matching_count() {
        let mut all = Vec::new();
        enumerate(255, &mut vec![], &mut all);
        assert_eq!(all.len(), 105);
        for n in 1..=7 {
            let (mut v, rules) = setup(n);
            v["last_met"] = json!([]);
            let rs = parse_update(&v, &rules, [0; 32]).unwrap();
            assert!(rs.iter().all(|r| (r.weight - 1. / n as f64).abs() < 1e-9));
        }
    }
    #[test]
    fn recent_pairs_and_bad_history() {
        let (mut v, rules) = setup(7);
        v["last_met"] = json!([["@home", "r0", 1]]);
        let rs = parse_update(&v, &rules, [0; 32]).unwrap();
        assert!(rs[0].weight < rs[1].weight);
        v["last_met"] = json!([["@home", "r0", 1], ["r0", "@home", 2]]);
        assert!(parse_update(&v, &rules, [0; 32]).is_err());
        v["last_met"] = json!([["@home", "absent", 1]]);
        assert!(parse_update(&v, &rules, [0; 32]).is_err());
    }
    #[test]
    fn seven_to_eight_and_reordered_duplicate_units() {
        let (v, rules) = setup(1);
        let mut s = (*parse_update(&v, &rules, [0; 32]).unwrap()[0].spec).clone();
        s.home_base[0].0 = s.home_base[2].0.clone();
        let mut old = s.clone();
        old.home_base.pop();
        old.n_home -= 1;
        s.home_base.swap(0, 2);
        let mut p = layout(&old.home_base);
        p[1] = layout(&s.home_base)[7];
        let q = transfer(&old, &s, &p);
        assert_eq!(q[2], p[0]);
        assert_eq!(q[0], p[2]);
        assert_eq!(parse_pos(&pos_json(&q, 8), 8), q);
    }
}
