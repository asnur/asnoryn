//! Request-scoped values, like Go's `context.Context` but without passing it down:
//! store a value once (usually in a middleware or a handler) and read it anywhere
//! the same request is handled — handlers, usecases, repositories, the HTTP client.
//!
//! ```
//! use asnoryn_core::context::{self, Context};
//!
//! #[derive(Clone, Debug, PartialEq)]
//! struct TenantId(String);
//!
//! Context::new().enter(|| {
//!     context::insert(TenantId("acme".into()));
//!     // ... deeper in the call stack, without a parameter:
//!     assert_eq!(context::get::<TenantId>(), Some(TenantId("acme".into())));
//! });
//! ```
//!
//! Values are keyed by type, so wrap plain values in your own type (`TenantId`
//! rather than `String`); each type holds one value.
//!
//! The context follows the request's future, also across `.await`. Work moved to
//! `tokio::spawn` runs elsewhere: carry the context along with
//! [`ContextExt::in_current_context`].

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{self, Poll};

use pin_project_lite::pin_project;

type Values = HashMap<TypeId, Box<dyn Any + Send + Sync>>;

thread_local! {
    static CURRENT: RefCell<Option<Context>> = const { RefCell::new(None) };
}

/// Shared by every clone: a value inserted through one clone is visible to all.
#[derive(Clone, Default)]
pub struct Context {
    values: Arc<Mutex<Values>>,
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    /// The context of the request being handled. `None` outside a request, and
    /// in a spawned task that was not wrapped with `in_current_context`.
    pub fn current() -> Option<Self> {
        CURRENT.with(|current| current.borrow().clone())
    }

    /// A clone of the value of type `T`.
    pub fn get<T: Clone + Send + Sync + 'static>(&self) -> Option<T> {
        self.lock()
            .get(&TypeId::of::<T>())
            .and_then(|value| value.downcast_ref::<T>())
            .cloned()
    }

    /// Stores `value`, replacing the previous value of the same type.
    pub fn insert<T: Send + Sync + 'static>(&self, value: T) {
        self.lock().insert(TypeId::of::<T>(), Box::new(value));
    }

    pub fn remove<T: Send + Sync + 'static>(&self) -> Option<T> {
        let value = self.lock().remove(&TypeId::of::<T>())?;
        value.downcast::<T>().ok().map(|value| *value)
    }

    /// Runs `f` with this as the current context.
    pub fn enter<R>(&self, f: impl FnOnce() -> R) -> R {
        let _current = Guard::enter(Some(self));
        f()
    }

    /// Makes this the current context every time `future` runs.
    pub fn scope<F: Future>(self, future: F) -> Scoped<F> {
        Scoped {
            future,
            context: Some(self),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Values> {
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context").finish_non_exhaustive()
    }
}

/// The value of type `T` in the current context.
pub fn get<T: Clone + Send + Sync + 'static>() -> Option<T> {
    CURRENT.with(|current| current.borrow().as_ref()?.get())
}

/// Stores `value` in the current context. Returns `false`, and drops the value,
/// outside a request.
pub fn insert<T: Send + Sync + 'static>(value: T) -> bool {
    CURRENT.with(|current| match current.borrow().as_ref() {
        Some(context) => {
            context.insert(value);
            true
        }
        None => false,
    })
}

pub trait ContextExt: Future + Sized {
    /// Carries the current context into a future that runs elsewhere:
    /// `tokio::spawn(send_email(user).in_current_context())`.
    fn in_current_context(self) -> Scoped<Self> {
        Scoped {
            future: self,
            context: Context::current(),
        }
    }
}

impl<F: Future> ContextExt for F {}

pin_project! {
    /// A future that runs with a given context as the current one.
    pub struct Scoped<F> {
        #[pin]
        future: F,
        context: Option<Context>,
    }
}

impl<F: Future> Future for Scoped<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let _current = Guard::enter(this.context.as_ref());
        this.future.poll(cx)
    }
}

/// Makes a context current until dropped, then restores the previous one.
struct Guard(Option<Context>);

impl Guard {
    fn enter(context: Option<&Context>) -> Self {
        Self(CURRENT.with(|current| current.replace(context.cloned())))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        CURRENT.with(|current| *current.borrow_mut() = self.0.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq)]
    struct TenantId(&'static str);

    #[test]
    fn values_are_keyed_by_type_and_shared_by_clones() {
        let context = Context::new();
        let clone = context.clone();

        clone.insert(TenantId("acme"));
        clone.insert(7_u32);
        assert_eq!(context.get::<TenantId>(), Some(TenantId("acme")));
        assert_eq!(context.get::<u32>(), Some(7));

        context.insert(TenantId("globex"));
        assert_eq!(clone.get::<TenantId>(), Some(TenantId("globex")));
        assert_eq!(clone.remove::<TenantId>(), Some(TenantId("globex")));
        assert_eq!(context.get::<TenantId>(), None);
    }

    #[test]
    fn outside_a_context_nothing_is_stored() {
        assert!(Context::current().is_none());
        assert!(!insert(TenantId("acme")));
        assert_eq!(get::<TenantId>(), None);
    }

    #[test]
    fn enter_nests_and_restores() {
        let outer = Context::new();
        outer.insert(TenantId("outer"));

        outer.enter(|| {
            let inner = Context::new();
            inner.insert(TenantId("inner"));
            inner.enter(|| assert_eq!(get::<TenantId>(), Some(TenantId("inner"))));
            assert_eq!(get::<TenantId>(), Some(TenantId("outer")));
        });
        assert!(Context::current().is_none());
    }

    async fn deep_in_the_call_stack() -> Option<TenantId> {
        tokio::task::yield_now().await;
        get::<TenantId>()
    }

    #[tokio::test]
    async fn scope_survives_await_and_sees_later_inserts() {
        let context = Context::new();
        let read = context.clone().scope(async {
            assert!(insert(TenantId("set in a handler")));
            deep_in_the_call_stack().await
        });

        assert_eq!(read.await, Some(TenantId("set in a handler")));
        assert_eq!(context.get::<TenantId>(), Some(TenantId("set in a handler")));
        assert!(Context::current().is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawned_tasks_need_in_current_context() {
        let context = Context::new();
        context.insert(TenantId("acme"));

        let (lost, carried) = context
            .scope(async {
                let lost = tokio::spawn(deep_in_the_call_stack()).await.unwrap();
                let carried = tokio::spawn(deep_in_the_call_stack().in_current_context())
                    .await
                    .unwrap();
                (lost, carried)
            })
            .await;

        assert_eq!(lost, None);
        assert_eq!(carried, Some(TenantId("acme")));
    }
}
