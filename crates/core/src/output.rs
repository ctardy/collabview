//! Texte de la sortie d'un run (jalon 5, lot D) : ce qui est montré à
//! l'interface à partir des octets conservés de `output.log`.
//!
//! - Décodage UTF-8 **à la lecture** (07 §4.2, décision n° 5) : une
//!   séquence incomplète en fin de morceau est reportée (non consommée),
//!   jamais remplacée, sauf si le segment est **fermé** (suivi d'un `gap`
//!   ou fin d'un run terminé) ; une séquence invalide devient U+FFFD et
//!   l'appelant le signale une fois par run en `WARN` (EXF-RUN-004).
//! - Séquences d'échappement ANSI retirées (couleurs non interprétées en
//!   v1, EXF-RUN-004) : CSI (`ESC [` … octet final), chaînes OSC, DCS, PM,
//!   APC (jusqu'à BEL ou `ESC \`), échappements de deux ou trois octets.
//!   Une séquence incomplète en fin de morceau ouvert est reportée.
//! - Caractères de contrôle (décision du lot D, 2026-12-12) : la tabulation
//!   est gardée ; `\n`, `\r\n` et `\r` seul terminent une ligne ; les autres
//!   contrôles C0 et DEL sont retirés ; les contrôles C1 et les contrôles
//!   bidirectionnels (U+202A–U+202E, U+2066–U+2069) deviennent U+FFFD : le
//!   texte affiché ne peut ni se déguiser ni piloter l'affichage.
//! - Lignes : chaque morceau de ligne porte sa position en octets dans
//!   `output.log` (EXF-RUN-014) ; une ligne de plus de [`LINE_MAX_BYTES`]
//!   octets est coupée en morceaux (`complete = false` sauf le dernier), à
//!   une limite de caractère.
//!
//! Le texte rendu est toujours du texte : l'interface l'affiche par
//! `textContent` (ENF-UIS-003).

/// Taille maximale d'un morceau de ligne, en octets UTF-8 du texte rendu.
pub const LINE_MAX_BYTES: usize = 16 * 1024;

/// Longueur maximale de l'extrait d'une ligne trouvée par la recherche,
/// en caractères (EXF-UI-009).
pub const EXCERPT_MAX_CHARS: usize = 256;

/// Longueur maximale d'une séquence d'échappement avant d'y renoncer :
/// au-delà, `ESC` est retiré seul et le reste est rendu comme texte.
const ESCAPE_MAX_BYTES: usize = 4096;

/// Morceau de ligne décodé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputLine {
    /// Position en octets, dans `output.log`, du premier octet du morceau.
    pub offset: u64,
    /// Texte rendu, sans fin de ligne.
    pub text: String,
    /// `true` si le morceau finit la ligne (fin de ligne lue) ; `false` :
    /// la suite de la ligne est le morceau suivant.
    pub complete: bool,
}

/// Résultat de [`decode_output`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    /// Morceaux de lignes, dans l'ordre.
    pub lines: Vec<OutputLine>,
    /// Octets consommés depuis le début de l'entrée : la lecture suivante
    /// repart de `offset + consumed`.
    pub consumed: usize,
    /// Une séquence UTF-8 invalide a été remplacée par U+FFFD.
    pub replaced_invalid: bool,
}

/// Issue de l'examen d'une séquence d'échappement.
enum Escape {
    /// Séquence complète de `n` octets, retirée.
    Skip(usize),
    /// Séquence incomplète en fin d'entrée.
    Incomplete,
    /// Pas une séquence reconnue : `ESC` retiré seul.
    Lone,
}

fn escape_len(bytes: &[u8]) -> Escape {
    let Some(&kind) = bytes.get(1) else {
        return Escape::Incomplete;
    };
    match kind {
        b'[' => {
            for (i, &b) in bytes.iter().enumerate().skip(2) {
                if i >= ESCAPE_MAX_BYTES {
                    return Escape::Lone;
                }
                match b {
                    0x40..=0x7e => return Escape::Skip(i + 1),
                    0x20..=0x3f => {}
                    _ => return Escape::Lone,
                }
            }
            Escape::Incomplete
        }
        b']' | b'P' | b'^' | b'_' => {
            let mut i = 2;
            while let Some(&b) = bytes.get(i) {
                if i >= ESCAPE_MAX_BYTES {
                    return Escape::Lone;
                }
                if b == 0x07 {
                    return Escape::Skip(i + 1);
                }
                if b == 0x1b {
                    return match bytes.get(i + 1) {
                        Some(b'\\') => Escape::Skip(i + 2),
                        Some(_) => Escape::Lone,
                        None => Escape::Incomplete,
                    };
                }
                i += 1;
            }
            Escape::Incomplete
        }
        // Désignation d'un jeu de caractères : `ESC ( B`, `ESC # 8`…
        b'(' | b')' | b'*' | b'+' | b'-' | b'.' | b'/' | b'#' | b'%' | b' ' => {
            if bytes.len() >= 3 {
                Escape::Skip(3)
            } else {
                Escape::Incomplete
            }
        }
        0x30..=0x7e => Escape::Skip(2),
        _ => Escape::Lone,
    }
}

/// Longueur d'une séquence UTF-8 d'après son premier octet ; `None` :
/// octet de tête invalide.
fn utf8_len(lead: u8) -> Option<usize> {
    match lead {
        0xc2..=0xdf => Some(2),
        0xe0..=0xef => Some(3),
        0xf0..=0xf4 => Some(4),
        _ => None,
    }
}

/// `true` pour un caractère qui ne doit pas atteindre l'écran tel quel.
fn is_disguising(c: char) -> bool {
    matches!(c, '\u{80}'..='\u{9f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

struct Builder {
    base: u64,
    lines: Vec<OutputLine>,
    text: String,
    start: usize,
}

impl Builder {
    fn push_char(&mut self, c: char, at: usize) {
        if self.text.len() + c.len_utf8() > LINE_MAX_BYTES {
            self.flush(false, at);
        }
        self.text.push(c);
    }

    /// Termine le morceau en cours ; le suivant commence à `next`.
    fn flush(&mut self, complete: bool, next: usize) {
        let text = std::mem::take(&mut self.text);
        self.lines.push(OutputLine {
            offset: self.base + self.start as u64,
            text,
            complete,
        });
        self.start = next;
    }
}

/// Décode `bytes`, lus à la position `base` de `output.log`. `closed` :
/// aucun octet ne suit dans ce segment (un `gap` le suit, ou le run est
/// terminé) ; une séquence incomplète finale est alors remplacée au lieu
/// d'être reportée.
#[must_use]
pub fn decode_output(base: u64, bytes: &[u8], closed: bool) -> Decoded {
    let mut b = Builder {
        base,
        lines: Vec::new(),
        text: String::new(),
        start: 0,
    };
    let mut replaced = false;
    let mut i = 0;
    let mut consumed = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        match byte {
            b'\n' => {
                b.flush(true, i + 1);
                i += 1;
            }
            b'\r' => match bytes.get(i + 1) {
                Some(b'\n') => {
                    b.flush(true, i + 2);
                    i += 2;
                }
                Some(_) => {
                    b.flush(true, i + 1);
                    i += 1;
                }
                None if closed => {
                    b.flush(true, i + 1);
                    i += 1;
                }
                None => break,
            },
            0x1b => match escape_len(&bytes[i..]) {
                Escape::Skip(n) => i += n,
                Escape::Lone => i += 1,
                Escape::Incomplete if closed => i = bytes.len(),
                Escape::Incomplete => break,
            },
            b'\t' => {
                b.push_char('\t', i);
                i += 1;
            }
            0x00..=0x1f | 0x7f => i += 1,
            0x20..=0x7e => {
                b.push_char(char::from(byte), i);
                i += 1;
            }
            _ => {
                let Some(n) = utf8_len(byte) else {
                    replaced = true;
                    b.push_char('\u{fffd}', i);
                    i += 1;
                    consumed = i;
                    continue;
                };
                if i + n > bytes.len() {
                    // Séquence peut-être coupée : reportée si le segment
                    // continue et si ce qui est là est un début valide.
                    let tail_valid = bytes[i + 1..].iter().all(|c| (0x80..=0xbf).contains(c));
                    if !closed && tail_valid {
                        break;
                    }
                    replaced = true;
                    b.push_char('\u{fffd}', i);
                    i += 1;
                    consumed = i;
                    continue;
                }
                match std::str::from_utf8(&bytes[i..i + n]) {
                    Ok(s) => {
                        for c in s.chars() {
                            if is_disguising(c) {
                                b.push_char('\u{fffd}', i);
                            } else {
                                b.push_char(c, i);
                            }
                        }
                        i += n;
                    }
                    Err(_) => {
                        replaced = true;
                        b.push_char('\u{fffd}', i);
                        i += 1;
                    }
                }
            }
        }
        consumed = i;
    }
    if !b.text.is_empty() {
        b.flush(false, consumed);
    }
    Decoded {
        lines: b.lines,
        consumed,
        replaced_invalid: replaced,
    }
}

/// `true` si `line` contient `query`, texte simple (aucun métacaractère),
/// sensible à la casse ou non (EXF-UI-009). Requête vide : jamais trouvée.
#[must_use]
pub fn line_matches(line: &str, query: &str, case_sensitive: bool) -> bool {
    if query.is_empty() {
        return false;
    }
    if case_sensitive {
        line.contains(query)
    } else {
        line.to_lowercase().contains(&query.to_lowercase())
    }
}

/// Extrait de `line` autour de la première occurrence de `query`, au plus
/// [`EXCERPT_MAX_CHARS`] caractères ; la ligne entière si elle est courte.
#[must_use]
pub fn search_excerpt(line: &str, query: &str, case_sensitive: bool) -> String {
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= EXCERPT_MAX_CHARS {
        return line.to_owned();
    }
    // Texte replié (minuscules) et, pour chaque caractère replié, l'indice
    // du caractère d'origine : le passage en minuscules peut changer la
    // longueur (« İ » → deux caractères), la position est donc ramenée au
    // texte d'origine par cette table, jamais par l'indice replié.
    let mut hay: Vec<char> = Vec::with_capacity(chars.len());
    let mut origin: Vec<usize> = Vec::with_capacity(chars.len());
    for (i, c) in chars.iter().enumerate() {
        if case_sensitive {
            hay.push(*c);
            origin.push(i);
        } else {
            for l in c.to_lowercase() {
                hay.push(l);
                origin.push(i);
            }
        }
    }
    let needle: Vec<char> = if case_sensitive {
        query.chars().collect()
    } else {
        query.chars().flat_map(char::to_lowercase).collect()
    };
    let at = if needle.is_empty() || needle.len() > hay.len() {
        0
    } else {
        hay.windows(needle.len())
            .position(|w| w == needle.as_slice())
            .and_then(|p| origin.get(p).copied())
            .unwrap_or(0)
    };
    let before = (EXCERPT_MAX_CHARS - needle.len().min(EXCERPT_MAX_CHARS)) / 2;
    let start = at
        .saturating_sub(before)
        .min(chars.len() - EXCERPT_MAX_CHARS);
    chars[start..start + EXCERPT_MAX_CHARS].iter().collect()
}
