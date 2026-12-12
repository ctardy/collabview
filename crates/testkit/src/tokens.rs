//! Faux fournisseur de jeton OAuth (port `TokenProvider`). Le faux serveur
//! OAuth complet (04 §8) arrive au lot 1c.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use collabview_core::SecretString;
use collabview_core::auth::{AccessToken, AuthError};
use collabview_core::ports::TokenProvider;

/// Jetons programmés : `access_token` rend toujours le jeton **courant** ;
/// seul `refresh_after_rejection` passe au jeton suivant (le dernier est
/// répété). Les deux sortes d'appels sont comptées séparément.
#[derive(Debug)]
pub struct FakeTokens {
    answers: Mutex<VecDeque<Result<String, AuthError>>>,
    access_calls: AtomicUsize,
    refresh_calls: AtomicUsize,
    rejected: Mutex<Vec<String>>,
}

impl FakeTokens {
    /// Un seul jeton, rendu à chaque appel (rafraîchissement compris).
    #[must_use]
    pub fn constant(token: &str) -> Self {
        Self::sequence(vec![Ok(token.to_owned())])
    }

    /// Jetons successifs : le premier est courant, chaque rafraîchissement
    /// passe au suivant ; le dernier est répété indéfiniment.
    ///
    /// # Panics
    /// Si `answers` est vide (erreur de construction du test).
    #[must_use]
    pub fn sequence(answers: Vec<Result<String, AuthError>>) -> Self {
        assert!(!answers.is_empty(), "FakeTokens : au moins une réponse");
        Self {
            answers: Mutex::new(answers.into()),
            access_calls: AtomicUsize::new(0),
            refresh_calls: AtomicUsize::new(0),
            rejected: Mutex::new(Vec::new()),
        }
    }

    /// Nombre d'appels à `access_token`.
    #[must_use]
    pub fn access_calls(&self) -> usize {
        self.access_calls.load(Ordering::SeqCst)
    }

    /// Nombre d'appels à `refresh_after_rejection`.
    #[must_use]
    pub fn refresh_calls(&self) -> usize {
        self.refresh_calls.load(Ordering::SeqCst)
    }

    /// Jetons signalés comme refusés, dans l'ordre (valeurs de test).
    #[must_use]
    pub fn rejected(&self) -> Vec<String> {
        self.rejected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn current(answers: &VecDeque<Result<String, AuthError>>) -> Result<AccessToken, AuthError> {
        match answers.front() {
            Some(Ok(t)) => Ok(AccessToken(SecretString::new(t.clone()))),
            Some(Err(e)) => Err(e.clone()),
            None => Err(AuthError::NotConnected),
        }
    }
}

#[async_trait]
impl TokenProvider for FakeTokens {
    async fn access_token(&self) -> Result<AccessToken, AuthError> {
        self.access_calls.fetch_add(1, Ordering::SeqCst);
        let answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
        Self::current(&answers)
    }

    async fn refresh_after_rejection(
        &self,
        rejected: &AccessToken,
    ) -> Result<AccessToken, AuthError> {
        self.refresh_calls.fetch_add(1, Ordering::SeqCst);
        self.rejected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(rejected.0.expose_secret().to_owned());
        let mut answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
        let is_current = matches!(answers.front(), Some(Ok(t)) if t == rejected.0.expose_secret());
        if is_current && answers.len() > 1 {
            answers.pop_front();
        }
        Self::current(&answers)
    }
}
