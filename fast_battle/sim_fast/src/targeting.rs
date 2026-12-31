//! Exact-aligned targeting & pathing primitives mirroring `tft-engine` `board.rs` and `natives_tft.rs`.
//! - `blocked_of`: all other alive units' occupied hexes block pathing.
//! - `aa_keep_test`: current target kept iff alive, on board, not untargetable/deprioritized, and in reach.
//! - `choose_target` (compare_main): expands search radius from current reach upward by one hex step; for each radius
//!   considers candidates whose path to a hex within `radius` of the candidate's body is <= radius; compares by
//!   (pd, hd, d3, threat) (all integer/exact f32 distances) and picks the best.

use crate::engine::{cell_of, hexdist_rc, Unit, HexGrid, ROWS, COLS, SLOT_SIZE, NCELLS};

#[inline]
pub fn reach_of(range: f32) -> f32 {
    let buf = if (range.round() as i32) <= 3 { 0.18 } else { 0.72 };
    (range + buf) * SLOT_SIZE
}

#[inline]
pub fn in_reach_grid(grid: &HexGrid, a: usize, b: usize, range: f32) -> bool {
    let dx = grid.wx[a] - grid.wx[b];
    let dy = grid.wy[a] - grid.wy[b];
    let reach = reach_of(range);
    dx * dx + dy * dy < reach * reach
}

/// Compute BFS distance (in hex steps) from `start` to every reachable cell on the 8x7 board avoiding `occ` (255 = free, otherwise unit index + 1).
#[inline]
pub fn bfs_from(start: usize, occ: &[u8; NCELLS], grid: &HexGrid, out_dist: &mut [i16; NCELLS]) {
    for d in out_dist.iter_mut() { *d = 255; }
    let mut queue = [0u8; NCELLS];
    let mut qh = 0usize; let mut qt = 0usize;
    out_dist[start] = 0;
    queue[qt] = start as u8; qt += 1;
    while qh < qt {
        let cur = queue[qh] as usize; qh += 1;
        let dc = out_dist[cur] + 1;
        for k in 0..grid.nneigh[cur] as usize {
            let nb = grid.neighbors[cur][k] as usize;
            if out_dist[nb] != 255 { continue; }
            if occ[nb] != 255 { continue; } // all other units' hexes are blocked
            out_dist[nb] = dc;
            queue[qt] = nb as u8; qt += 1;
        }
    }
}

/// Compute minimum path distance (in cm-ish steps, matching engine's pd where adjacent free cells cost path step length)
/// from `start` to any free cell within world distance `rad` of `target_cell`.
/// Returns i32::MAX if no such cell is reachable.
#[inline]
pub fn path_distance_to_target(start: usize, target_cell: usize, rad: f32, grid: &HexGrid, occ: &[u8; NCELLS], dist: &mut [i16; NCELLS]) -> i32 {
    // The engine's `goal` closure checks `py_hypot(pos(c) - pos(target)) <= rad` for any candidate cell c (including start if already within rad).
    bfs_from(start, occ, grid, dist);
    // If start itself already within rad of target, path distance is 0 (matches engine: dist[start]=0 and is_goal(start) true).
    if in_reach_world(target_cell, start, rad, grid) { return 0; }
    let mut best = i32::MAX;
    for c in 0..NCELLS {
        if dist[c] == 255 { continue; }
        if in_reach_world(target_cell, c, rad, grid) {
            let d = dist[c] as i32;
            if d < best { best = d; }
        }
    }
    best
}

#[inline]
pub fn in_reach_world(target_cell: usize, c: usize, rad: f32, grid: &HexGrid) -> bool {
    let dx = grid.wx[target_cell] - grid.wx[c];
    let dy = grid.wy[target_cell] - grid.wy[c];
    dx * dx + dy * dy <= rad * rad
}

/// Full `choose_target` mirroring `compare_main`: candidate sorted by cell order, radius expands from `reach` by 214 cm steps.
pub fn choose_target_engine(
    units: &[Unit],
    my_idx: usize,
    grid: &HexGrid,
    occ: &[u8; NCELLS],
    targetable: &[bool],
    deprioritized: &[bool],
    threat: &[f32],
) -> isize {
    let u = &units[my_idx];
    let start = u.cell as usize;
    let (sr, sc) = ((start as i32) / COLS, (start as i32) % COLS);
    let my_team = u.team;
    let mut dist = [255i16; NCELLS];
    bfs_from(start, occ, grid, &mut dist);

    let reach = reach_of(u.range_hex);
    let maxr = reach + SLOT_SIZE * 9.0;
    let mut radius = reach;
    let mut best_j: isize = -1;

    // Precompute candidate list in slot order (compare_main uses slot order iteration for tie-breaking)
    let mut cand_order: Vec<(usize, usize)> = Vec::with_capacity(units.len()); // (slot, unit_idx)
    for j in 0..units.len() {
        if j == my_idx || !units[j].alive || units[j].team == my_team { continue; }
        cand_order.push((units[j].cell as usize, j));
    }
    cand_order.sort_by_key(|x| x.0);

    // Precompute pd for each candidate at minimum needed radius lazily:
    // For a candidate to be in range at `radius`, its body must be within `radius` of start (d3 <= radius)
    // OR reachable via a path whose intermediate cells are free and land within `radius` of candidate.
    // Engine's search_distance computes shortest path steps to ANY hex with hex_distance_to_target_body <= radius;
    // the search returns Some(dist_steps) iff reachable, and `cand_record` compares that pd directly!
    while radius <= maxr + 0.1 {
        best_j = -1;
        let mut best_key: Option<(i32, i32, f32, f32, f32)> = None; // (pd_steps, hd, d3, threat_neg, facing_bonus)
        for &(_, j) in &cand_order {
            // Candidate must be reachable to within `radius` along free hexes; compute min BFS dist over cells within `radius` of target cell:
            let tc = units[j].cell as usize;
            let (tr, tc_col) = ((tc as i32) / COLS, (tc as i32) % COLS);
            let hd = hexdist_rc(sr, sc, tr, tc_col);
            // Find min path steps to a cell within `radius` of tc
            let mut min_steps = i32::MAX;
            for c in 0..NCELLS {
                if dist[c] == 255 { continue; }
                // quick hex-distance upper bound check on world distance
                let dx = grid.wx[c] - grid.wx[tc]; let dy = grid.wy[c] - grid.wy[tc];
                if dx * dx + dy * dy <= radius * radius {
                    let d = dist[c] as i32;
                    if d < min_steps { min_steps = d; }
                    // Note: pd is dist to the chosen cell; for closed radius, dist steps to nearest qualifying cell:
                }
            }
            if min_steps == i32::MAX { continue; }
            let dx = grid.wx[tc] - grid.wx[start]; let dy = grid.wy[tc] - grid.wy[start];
            let d3 = (dx * dx + dy * dy).sqrt();
            // Key: pd, hd, d3 (within 10 cm treated equal), then threat (higher threat wins), then lowest unit slot
            let key = (min_steps, hd, d3, -threat[j], units[j].cell as f32);
            let better = match &best_key {
                None => true,
                Some(bk) => {
                    if key.0 != bk.0 { key.0 < bk.0 }
                    else if key.1 != bk.1 { key.1 < bk.1 }
                    else if (key.2 - bk.2).abs() > 10.0 { key.2 < bk.2 }
                    else { key.3 < bk.3 }
                }
            };
            if better { best_key = Some(key); best_j = j as isize; }
        }
        if best_j >= 0 { return best_j; }
        radius += SLOT_SIZE;
    }
    -1
}

/// Compute shortest next-step hex from `from` to `to` avoiding occupied cells (reconstruct path via BFS prev).
pub fn bfs_next_step(from: usize, to: usize, occ: &[u8; NCELLS], grid: &HexGrid, dist: &mut [i16; NCELLS], prev: &mut [u8; NCELLS]) -> usize {
    bfs_from(from, occ, grid, dist);
    for p in prev.iter_mut() { *p = 255; }
    // Run BFS tracking prev properly
    let mut queue = [0u8; NCELLS];
    let mut qh = 0usize; let mut qt = 0usize;
    for d in dist.iter_mut() { *d = 255; }
    dist[from] = 0; queue[qt] = from as u8; qt += 1;
    while qh < qt {
        let cur = queue[qh] as usize; qh += 1;
        for k in 0..grid.nneigh[cur] as usize {
            let nb = grid.neighbors[cur][k] as usize;
            if dist[nb] != 255 || occ[nb] != 255 { continue; }
            dist[nb] = dist[cur] + 1;
            prev[nb] = cur as u8;
            queue[qt] = nb as u8; qt += 1;
        }
    }
    // Pick goal cell = reachable cell minimizing (hex dist to target, BFS steps)
    let (tr, tc) = ((to as i32) / COLS, (to as i32) % COLS);
    let mut goal = from;
    let mut best_h = hexdist_rc((from as i32)/COLS, (from as i32)%COLS, tr, tc);
    let mut best_d = 0i16;
    for c in 0..NCELLS {
        if dist[c] == 255 || occ[c] != 255 { continue; }
        let hd = hexdist_rc((c as i32)/COLS, (c as i32)%COLS, tr, tc);
        if hd < best_h || (hd == best_h && dist[c] < best_d) {
            best_h = hd; best_d = dist[c]; goal = c;
        }
    }
    if goal == from { return from; }
    let mut cur = goal;
    while prev[cur] != 255 && prev[cur] as usize != from {
        cur = prev[cur] as usize;
    }
    cur
}

/// BFS from `start` treating all occupied cells except `start` as blocked.
pub fn bfs_from_self_free(start: usize, occ: &[u8; NCELLS], my_idx: usize, grid: &HexGrid, out_dist: &mut [i16; NCELLS]) {
    for d in out_dist.iter_mut() { *d = 255; }
    let mut queue = [0u8; NCELLS];
    let mut qh = 0usize; let mut qt = 0usize;
    out_dist[start] = 0;
    queue[qt] = start as u8; qt += 1;
    while qh < qt {
        let cur = queue[qh] as usize; qh += 1;
        let dc = out_dist[cur] + 1;
        for k in 0..grid.nneigh[cur] as usize {
            let nb = grid.neighbors[cur][k] as usize;
            if out_dist[nb] != 255 { continue; }
            if occ[nb] != 255 && occ[nb] as usize != my_idx + 1 { continue; }
            out_dist[nb] = dc;
            queue[qt] = nb as u8; qt += 1;
        }
    }
}

#[derive(Clone, Copy)]
struct TRec { j: usize, pd: i32, hd: i32, d3: f32, threat: f32, unt: bool, dep: bool, cell: usize }

fn better_main(bk: &TRec, ck: &TRec) -> bool {
    if ck.unt != bk.unt { return !ck.unt; }
    if ck.dep != bk.dep { return !ck.dep; }
    if ck.pd != bk.pd { return ck.pd < bk.pd; }
    if ck.hd != bk.hd { return ck.hd < bk.hd; }
    if (ck.d3 - bk.d3).abs() > 10.0 { return ck.d3 < bk.d3; }
    if (ck.threat - bk.threat).abs() > 1e-8 { return ck.threat > bk.threat; }
    false
}

/// Exact mirror of engine `choose_target` (board.rs).
pub fn choose_target_exact(
    units: &[Unit],
    my_idx: usize,
    grid: &HexGrid,
    occ: &[u8; NCELLS],
    untargetable: &[bool],
    deprioritized: &[bool],
    threat: &[f32],
    tie_jitter: f32,
    rng_state: &mut u64,
) -> usize {
    let u = &units[my_idx];
    let start = u.cell as usize;
    let (sr, sc) = ((start as i32) / COLS, (start as i32) % COLS);
    let my_team = u.team;
    let mut dist = [255i16; NCELLS];
    bfs_from_self_free(start, occ, my_idx, grid, &mut dist);

    let reach = reach_of(u.range_hex);
    let maxr = SLOT_SIZE * 14.0;
    let mut radius = reach;

    let mut cands: Vec<usize> = (0..units.len())
        .filter(|&j| j != my_idx && units[j].alive && units[j].team != my_team)
        .collect();
    cands.sort_by_key(|&j| (units[j].cell, j));

    let mut recs: Vec<TRec> = Vec::with_capacity(cands.len());
    let mut best_rec: Option<TRec> = None;
    while radius <= maxr + 1.0 {
        recs.clear();
        best_rec = None;
        for &j in &cands {
            let tc = units[j].cell as usize;
            let (tr, tcc) = ((tc as i32) / COLS, (tc as i32) % COLS);
            let hd = hexdist_rc(sr, sc, tr, tcc);
            let min_steps = min_path_steps_within_radius(&dist, tc, radius, grid);
            if min_steps == i32::MAX { continue; }
            let dx = grid.wx[tc] - grid.wx[start]; let dy = grid.wy[tc] - grid.wy[start];
            let mut d3 = (dx * dx + dy * dy).sqrt();
            if tie_jitter > 0.0 {
                *rng_state ^= *rng_state << 13; *rng_state ^= *rng_state >> 7; *rng_state ^= *rng_state << 17;
                d3 += ((*rng_state >> 33) as f32 / 4_294_967_296.0 - 0.5) * tie_jitter;
            }
            let r = TRec { j, pd: min_steps, hd, d3, threat: threat[j], unt: untargetable[j], dep: deprioritized[j], cell: units[j].cell as usize };
            if best_rec.as_ref().map_or(true, |bk| better_main(bk, &r)) { best_rec = Some(r); }
        }
        if best_rec.is_some() { break; }
        radius += SLOT_SIZE;
    }
    let Some(best_r) = best_rec else {
        return cands.first().copied().unwrap_or(my_idx);
    };

    // Neighbour pass
    let (br, bc) = ((best_r.cell as i32) / COLS, (best_r.cell as i32) % COLS);
    for &j in &cands {
        if j == best_r.j { continue; }
        if hexdist_rc(br, bc, units[j].r as i32, units[j].col as i32) != 1 { continue; }
        let tc = units[j].cell as usize;
        let min_steps = min_path_steps_within_radius(&dist, tc, radius, grid);
        if min_steps == i32::MAX { continue; }
        let dx = grid.wx[tc] - grid.wx[start]; let dy = grid.wy[tc] - grid.wy[start];
        let cr = TRec { j, pd: min_steps, hd: hexdist_rc(sr, sc, units[j].r as i32, units[j].col as i32), d3: (dx*dx+dy*dy).sqrt(), threat: threat[j], unt: untargetable[j], dep: deprioritized[j], cell: units[j].cell as usize };
        let beats = if cr.unt != best_r.unt { !cr.unt }
            else if cr.dep != best_r.dep { !cr.dep }
            else if cr.pd != best_r.pd { cr.pd < best_r.pd }
            else if cr.hd != best_r.hd { cr.hd < best_r.hd }
            else if (cr.threat - best_r.threat).abs() > 1e-8 { cr.threat > best_r.threat }
            else if (cr.d3 - best_r.d3).abs() > 10.0 { cr.d3 < best_r.d3 }
            else { false };
        if beats { return j; }
    }
    best_r.j
}

fn min_path_steps_within_radius(dist: &[i16; NCELLS], tc: usize, radius: f32, grid: &HexGrid) -> i32 {
    let mut min_steps = i32::MAX;
    for c in 0..NCELLS {
        if dist[c] == 255 { continue; }
        let dx = grid.wx[c] - grid.wx[tc]; let dy = grid.wy[c] - grid.wy[tc];
        if dx * dx + dy * dy <= radius * radius {
            let d = dist[c] as i32;
            if d < min_steps { min_steps = d; }
        }
    }
    min_steps
}

/// Find the next hex step along the shortest BFS path to any free cell within `reach` of `target_idx`'s position.
/// Fallback to hex-distance-1 free neighbour when surrounded.
pub fn next_move_cell_exact(
    my_idx: usize,
    target_idx: usize,
    units: &[Unit],
    grid: &HexGrid,
    occ: &[u8; NCELLS],
    reach: f32,
) -> usize {
    let start = units[my_idx].cell as usize;
    let tc = units[target_idx].cell as usize;
    let mut dist = [255i16; NCELLS];
    let mut prev = [255u8; NCELLS];
    for d in dist.iter_mut() { *d = 255; }
    for p in prev.iter_mut() { *p = 255; }
    let mut queue = [0u8; NCELLS];
    let mut qh = 0usize; let mut qt = 0usize;
    dist[start] = 0; queue[qt] = start as u8; qt += 1;
    while qh < qt {
        let cur = queue[qh] as usize; qh += 1;
        for k in 0..grid.nneigh[cur] as usize {
            let nb = grid.neighbors[cur][k] as usize;
            if dist[nb] != 255 || occ[nb] != 255 { continue; }
            dist[nb] = dist[cur] + 1;
            prev[nb] = cur as u8;
            queue[qt] = nb as u8; qt += 1;
        }
    }
    let mut best_goal = usize::MAX; let mut best_key = (i16::MAX, i32::MAX);
    for c in 0..NCELLS {
        if dist[c] == 255 || (c != start && occ[c] != 255) { continue; }
        let dx = grid.wx[c] - grid.wx[tc]; let dy = grid.wy[c] - grid.wy[tc];
        if dx*dx + dy*dy > reach*reach { continue; }
        let key = (dist[c], hexdist_rc((c as i32)/COLS, (c as i32)%COLS, units[my_idx].r as i32, units[my_idx].col as i32));
        if key < best_key { best_key = key; best_goal = c; }
    }
    if best_goal != usize::MAX && best_goal != start {
        let mut cur = best_goal;
        while prev[cur] != 255 && prev[cur] as usize != start {
            cur = prev[cur] as usize;
        }
        if prev[cur] as usize == start || cur == best_goal && prev[cur] == 255 && cur != start {
            if prev[cur] as usize == start { return cur; }
        }
    }
    // Fallback: adjacent free cell minimizing hex distance to target
    let (tr, tcc) = (units[target_idx].r as i32, units[target_idx].col as i32);
    let mut best_nb = usize::MAX; let mut best_hd = hexdist_rc(units[my_idx].r as i32, units[my_idx].col as i32, tr, tcc);
    for k in 0..grid.nneigh[start] as usize {
        let nb = grid.neighbors[start][k] as usize;
        if occ[nb] != 255 { continue; }
        let hd = hexdist_rc((nb as i32)/COLS, (nb as i32)%COLS, tr, tcc);
        if hd < best_hd { best_hd = hd; best_nb = nb; }
    }
    if best_nb != usize::MAX { best_nb } else { start }
}
