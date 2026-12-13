//! Tramage WebSocket (RFC 6455) côté serveur, pour la WebSocket du faux
//! noyau (04 §8, jalon 5, lot A). Écrit indépendamment du client de
//! `collabview-colab` : les deux implémentations se recoupent, et chacune
//! est confrontée aux exemples de la RFC (§1.3, §5.7).
//!
//! Le serveur exige des trames de client **masquées** (RFC 6455 §5.1) et
//! sans bit RSV (aucune extension négociée) : un écart est rendu en erreur,
//! que le faux Colab consigne comme violation du contrat.

use base64::Engine as _;
use sha1::{Digest as _, Sha1};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Taille maximale d'un message du client.
const MAX_MESSAGE: usize = 1024 * 1024;

/// `Sec-WebSocket-Accept` pour `key` (RFC 6455 §4.2.2).
pub(crate) fn accept_key(key: &str) -> String {
    let mut h = Sha1::new();
    h.update(key.as_bytes());
    h.update(WS_GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

/// Événement lu sur la connexion.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Incoming {
    /// Message texte complet.
    Text(String),
    /// Trame de fermeture du client.
    Close,
    /// Connexion fermée sans trame de fermeture.
    Eof,
}

/// Connexion WebSocket côté serveur.
pub(crate) struct ServerWs<S> {
    stream: S,
}

impl<S: AsyncRead + AsyncWrite + Unpin> ServerWs<S> {
    pub(crate) fn new(stream: S) -> Self {
        Self { stream }
    }

    async fn write_frame(&mut self, op: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut out = vec![0x80 | op];
        match (u8::try_from(payload.len()), u16::try_from(payload.len())) {
            (Ok(n), _) if n < 126 => out.push(n),
            (_, Ok(n)) => {
                out.push(126);
                out.extend_from_slice(&n.to_be_bytes());
            }
            _ => {
                out.push(127);
                out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            }
        }
        out.extend_from_slice(payload);
        self.stream.write_all(&out).await?;
        self.stream.flush().await
    }

    /// Envoie un message texte (non masqué : trame du serveur).
    pub(crate) async fn send_text(&mut self, text: &str) -> std::io::Result<()> {
        self.write_frame(0x1, text.as_bytes()).await
    }

    /// Envoie une trame de fermeture (code 1000).
    pub(crate) async fn send_close(&mut self) -> std::io::Result<()> {
        self.write_frame(0x8, &1000_u16.to_be_bytes()).await
    }

    /// Message suivant du client ; `Err` : écart au protocole.
    pub(crate) async fn recv(&mut self) -> Result<Incoming, String> {
        let mut message: Option<Vec<u8>> = None;
        loop {
            let mut h = [0_u8; 2];
            if self.stream.read_exact(&mut h).await.is_err() {
                return Ok(Incoming::Eof);
            }
            let fin = h[0] & 0x80 != 0;
            if h[0] & 0x70 != 0 {
                return Err("trame du client avec un bit RSV levé".to_owned());
            }
            let op = h[0] & 0x0F;
            if h[1] & 0x80 == 0 {
                return Err("trame du client non masquée (RFC 6455 §5.1)".to_owned());
            }
            let len = match h[1] & 0x7F {
                126 => {
                    let mut b = [0_u8; 2];
                    if self.stream.read_exact(&mut b).await.is_err() {
                        return Ok(Incoming::Eof);
                    }
                    u64::from(u16::from_be_bytes(b))
                }
                127 => {
                    let mut b = [0_u8; 8];
                    if self.stream.read_exact(&mut b).await.is_err() {
                        return Ok(Incoming::Eof);
                    }
                    u64::from_be_bytes(b)
                }
                n => u64::from(n),
            };
            let len = usize::try_from(len)
                .ok()
                .filter(|l| *l <= MAX_MESSAGE)
                .ok_or("trame du client trop longue")?;
            let mut mask = [0_u8; 4];
            let mut payload = vec![0_u8; len];
            if self.stream.read_exact(&mut mask).await.is_err()
                || self.stream.read_exact(&mut payload).await.is_err()
            {
                return Ok(Incoming::Eof);
            }
            for (b, m) in payload.iter_mut().zip(mask.iter().cycle()) {
                *b ^= m;
            }
            match op {
                0x8 => return Ok(Incoming::Close),
                0x9 => {
                    if self.write_frame(0xA, &payload).await.is_err() {
                        return Ok(Incoming::Eof);
                    }
                }
                0xA => {}
                0x1 => {
                    if message.is_some() {
                        return Err("nouveau message avant la fin du précédent".to_owned());
                    }
                    message = Some(payload);
                }
                0x0 => match message.as_mut() {
                    Some(m) => m.extend_from_slice(&payload),
                    None => return Err("continuation sans début".to_owned()),
                },
                0x2 => return Err("message binaire du client (non attendu)".to_owned()),
                other => return Err(format!("code d'opération réservé {other:#x}")),
            }
            if fin
                && op <= 0x2
                && let Some(m) = message.take()
            {
                return String::from_utf8(m)
                    .map(Incoming::Text)
                    .map_err(|_| "message texte non UTF-8".to_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_6455_accept_example() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[tokio::test]
    async fn rfc_6455_masked_hello_is_read_and_unmasked_frames_refused() {
        let (mut client, server) = tokio::io::duplex(1024);
        client
            .write_all(&[
                0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
            ])
            .await
            .unwrap();
        client.write_all(&[0x81, 0x01, b'a']).await.unwrap();
        let mut ws = ServerWs::new(server);
        assert_eq!(ws.recv().await.unwrap(), Incoming::Text("Hello".to_owned()));
        assert!(ws.recv().await.unwrap_err().contains("non masquée"));
    }
}
