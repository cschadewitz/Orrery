//! Where a test steps into a call: `vi.spyOn(object, "method")` with its `mockImplementationOnce` and
//! `mockImplementation`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use orrery_base::{LocalBoxFuture, Promise, Resolver, Result};

/// The real call. It starts when it is awaited, and never when it is dropped.
pub type Original<O> = LocalBoxFuture<'static, Result<O>>;
pub type Step<I, O> = Rc<dyn Fn(I, Original<O>) -> LocalBoxFuture<'static, Result<O>>>;

/// One method of a fake: what it was asked, and what the test does instead.
pub struct Seam<I, O> {
    once: RefCell<VecDeque<Step<I, O>>>,
    always: RefCell<Option<Step<I, O>>>,
    calls: RefCell<Vec<I>>,
}

impl<I, O> Default for Seam<I, O> {
    fn default() -> Self {
        Seam {
            once: RefCell::default(),
            always: RefCell::default(),
            calls: RefCell::default(),
        }
    }
}

impl<I: Clone + 'static, O: 'static> Seam<I, O> {
    /// `mockImplementationOnce`.
    pub fn once<F>(&self, step: impl Fn(I, Original<O>) -> F + 'static)
    where
        F: Future<Output = Result<O>> + 'static,
    {
        self.once.borrow_mut().push_back(boxed(step));
    }

    /// `mockImplementation`.
    pub fn always<F>(&self, step: impl Fn(I, Original<O>) -> F + 'static)
    where
        F: Future<Output = Result<O>> + 'static,
    {
        self.always.replace(Some(boxed(step)));
    }

    /// `mockRestore`.
    pub fn restore(&self) {
        self.once.borrow_mut().clear();
        self.always.take();
    }

    /// `mockClear`.
    pub fn forget(&self) {
        self.calls.borrow_mut().clear();
    }

    pub fn calls(&self) -> Vec<I> {
        self.calls.borrow().clone()
    }

    pub fn count(&self) -> usize {
        self.calls.borrow().len()
    }

    pub async fn call(&self, input: I, original: impl Future<Output = Result<O>> + 'static) -> Result<O> {
        self.calls.borrow_mut().push(input.clone());
        let step = self.once.borrow_mut().pop_front();
        let step = step.or_else(|| self.always.borrow().clone());
        match step {
            Some(step) => step(input, Box::pin(original)).await,
            None => original.await,
        }
    }
}

fn boxed<I, O, F>(step: impl Fn(I, Original<O>) -> F + 'static) -> Step<I, O>
where
    F: Future<Output = Result<O>> + 'static,
{
    Rc::new(move |input, original| Box::pin(step(input, original)))
}

/// A gate that is opened once: `latch()` of the TypeScript suites.
#[derive(Clone)]
pub struct Latch {
    opened: Promise<()>,
    opener: Resolver<()>,
}

impl Default for Latch {
    fn default() -> Self {
        let (opened, opener) = Promise::with_resolver();
        Latch { opened, opener }
    }
}

impl Latch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn release(&self) {
        self.opener.resolve(());
    }

    pub async fn wait(&self) {
        self.opened.clone().await;
    }
}
