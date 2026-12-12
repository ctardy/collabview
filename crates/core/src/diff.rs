//! Comparaison de deux versions d'un prompt, ligne à ligne (EXF-PRM-001).
//!
//! Algorithme de Myers (plus courte suite d'ajouts et de retraits), après
//! retrait des lignes communes en tête et en fin. Le nombre de lignes
//! modifiées est borné par [`DIFF_MAX_EDITS`] (décision du 2026-12-12) :
//! au-delà, la comparaison est refusée explicitement ([`DiffTooLarge`]),
//! jamais tronquée. Lignes découpées par `str::lines` (`\n` ou `\r\n`).
//!
//! Module pur (ENF-ARC-002).

/// Nombre maximal de lignes ajoutées ou retirées dans une comparaison
/// (mémoire bornée : au plus `DIFF_MAX_EDITS²` entiers).
pub const DIFF_MAX_EDITS: usize = 2_000;

/// Nature d'une ligne de la comparaison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiffOp {
    /// Présente dans les deux versions.
    Same,
    /// Ajoutée dans la nouvelle version.
    Added,
    /// Retirée de l'ancienne version.
    Removed,
}

/// Une ligne de la comparaison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// Nature.
    pub op: DiffOp,
    /// Texte de la ligne, sans sa fin de ligne.
    pub text: String,
}

/// Comparaison refusée : trop de lignes modifiées.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("plus de {max} lignes modifiées : comparaison refusée")]
pub struct DiffTooLarge {
    /// Borne dépassée.
    pub max: usize,
}

/// Compare `old` et `new` ligne à ligne.
///
/// # Errors
/// [`DiffTooLarge`] au-delà de `max_edits` lignes ajoutées ou retirées.
pub fn diff_lines(old: &str, new: &str, max_edits: usize) -> Result<Vec<DiffLine>, DiffTooLarge> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let am = &a[prefix..a.len() - suffix];
    let bm = &b[prefix..b.len() - suffix];
    let mut out: Vec<DiffLine> = a[..prefix].iter().map(|l| line(DiffOp::Same, l)).collect();
    out.extend(myers(am, bm, max_edits)?);
    out.extend(a[a.len() - suffix..].iter().map(|l| line(DiffOp::Same, l)));
    Ok(out)
}

fn line(op: DiffOp, text: &str) -> DiffLine {
    DiffLine {
        op,
        text: text.to_owned(),
    }
}

/// Myers, avec la trace des fronts pour reconstruire le chemin.
fn myers(a: &[&str], b: &[&str], max_edits: usize) -> Result<Vec<DiffLine>, DiffTooLarge> {
    let n = a.len();
    let m = b.len();
    if n + m > 0 && (n == 0 || m == 0) {
        if n + m > max_edits {
            return Err(DiffTooLarge { max: max_edits });
        }
        let mut out: Vec<DiffLine> = a.iter().map(|l| line(DiffOp::Removed, l)).collect();
        out.extend(b.iter().map(|l| line(DiffOp::Added, l)));
        return Ok(out);
    }
    let limit = (n + m).min(max_edits);
    // Diagonale k = x - y, décalée de `limit` pour indexer.
    let off = limit as isize;
    let width = 2 * limit + 3;
    let mut v = vec![0usize; width];
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let idx = |k: isize| (k + off + 1) as usize;
    let mut found = None;
    for d in 0..=limit as isize {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let mut x = if k == -d || (k != d && v[idx(k - 1)] < v[idx(k + 1)]) {
                v[idx(k + 1)]
            } else {
                v[idx(k - 1)] + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            v[idx(k)] = x;
            if x >= n && y >= m {
                found = Some(d);
                break;
            }
            k += 2;
        }
        if found.is_some() {
            break;
        }
    }
    let Some(depth) = found else {
        return Err(DiffTooLarge { max: max_edits });
    };
    // Remontée du chemin, de la fin vers le début.
    let mut rev = Vec::new();
    let (mut x, mut y) = (n as isize, m as isize);
    for d in (1..=depth).rev() {
        let vd = &trace[d as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && vd[idx(k - 1)] < vd[idx(k + 1)]) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = vd[idx(prev_k)] as isize;
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            rev.push(line(DiffOp::Same, a[(x - 1) as usize]));
            x -= 1;
            y -= 1;
        }
        if x == prev_x {
            rev.push(line(DiffOp::Added, b[(y - 1) as usize]));
        } else {
            rev.push(line(DiffOp::Removed, a[(x - 1) as usize]));
        }
        x = prev_x;
        y = prev_y;
    }
    while x > 0 && y > 0 {
        rev.push(line(DiffOp::Same, a[(x - 1) as usize]));
        x -= 1;
        y -= 1;
    }
    rev.reverse();
    Ok(rev)
}
