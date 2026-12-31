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
