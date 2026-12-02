use std::{
    cell::OnceCell,
    fmt,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::runtime::{Context, NativeFunction, Object, Result, Value};

static NEXT_HOST_FUNCTION: AtomicU64 = AtomicU64::new(0);

type Callback = dyn Fn(&mut Context, Value, Vec<Value>) -> Result<Value>;

pub(in crate::runtime) struct HostFunction {
    pub(in crate::runtime) id: u64,
    pub(in crate::runtime) name: &'static str,
    pub(in crate::runtime) length: u8,
    pub(in crate::runtime) is_html_dda: bool,
    pub(in crate::runtime) callback: Box<Callback>,
    pub(in crate::runtime) backing: OnceCell<Rc<Object>>,
}

impl fmt::Debug for HostFunction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HostFunction")
            .field("name", &self.name)
            .field("length", &self.length)
            .finish_non_exhaustive()
    }
}

impl Context {
    /// Create a native JavaScript function backed by a Rust callback.
    ///
    /// The callback receives the executing context, receiver, and arguments.
    /// It can invoke a JavaScript function through the Vm trait to stay within
    /// the enclosing execution budget.
    pub fn host_function(
        &self,
        name: &'static str,
        length: u8,
        callback: impl Fn(&mut Context, Value, Vec<Value>) -> crate::VmResult<Value, Value> + 'static,
    ) -> Value {
        self.create_host_function(name, length, false, callback)
    }

    /// Create a callable host object with the Annex B `[[IsHTMLDDA]]` internal slot.
    pub fn host_html_dda_function(
        &self,
        name: &'static str,
        length: u8,
        callback: impl Fn(&mut Context, Value, Vec<Value>) -> crate::VmResult<Value, Value> + 'static,
    ) -> Value {
        self.create_host_function(name, length, true, callback)
    }

    fn create_host_function(
        &self,
        name: &'static str,
        length: u8,
        is_html_dda: bool,
        callback: impl Fn(&mut Context, Value, Vec<Value>) -> crate::VmResult<Value, Value> + 'static,
    ) -> Value {
        NativeFunction::host_function(Rc::new(HostFunction {
            id: NEXT_HOST_FUNCTION.fetch_add(1, Ordering::Relaxed),
            name,
            length,
            is_html_dda,
            callback: Box::new(callback),
            backing: OnceCell::new(),
        }))
    }
}
