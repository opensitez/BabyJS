use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// Counts of newly allocated BabyJS object and array containers.
///
/// Object counts include internal property objects and prototypes. Counts do
/// not measure bytes, backing buffers, strings, functions, promises, or how
/// many allocations remain live. Counters saturate at `u64::MAX`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeapAllocationCounts {
    pub objects: u64,
    pub arrays: u64,
}

impl HeapAllocationCounts {
    fn saturating_add(self, other: Self) -> Self {
        Self {
            objects: self.objects.saturating_add(other.objects),
            arrays: self.arrays.saturating_add(other.arrays),
        }
    }
}

type Counter = Rc<Cell<HeapAllocationCounts>>;

thread_local! {
    static ACTIVE: RefCell<Option<Counter>> = const { RefCell::new(None) };
}

struct ActiveCounter {
    current: Counter,
    previous: Option<Counter>,
}

impl Drop for ActiveCounter {
    fn drop(&mut self) {
        if let Some(previous) = &self.previous {
            previous.set(previous.get().saturating_add(self.current.get()));
        }
        let _ = ACTIVE.try_with(|active| active.replace(self.previous.take()));
    }
}

/// Run a synchronous operation and count BabyJS object and array allocations
/// made on the current thread while it runs. An outer measurement includes
/// allocations from nested measurements. If a nested call panics, its counts
/// through that point still go to the outer measurement.
///
/// This API and its constructor hooks are enabled by the
/// `heap-allocation-counts` Cargo feature.
pub fn count_heap_allocations<T>(operation: impl FnOnce() -> T) -> (T, HeapAllocationCounts) {
    let current = Rc::new(Cell::new(HeapAllocationCounts::default()));
    let Ok(previous) = ACTIVE.try_with(|active| active.replace(Some(current.clone()))) else {
        return (operation(), HeapAllocationCounts::default());
    };
    let active = ActiveCounter { current, previous };
    let result = operation();
    let counts = active.current.get();
    (result, counts)
}

fn record(update: impl FnOnce(&mut HeapAllocationCounts)) {
    let _ = ACTIVE.try_with(|active| {
        if let Some(counter) = active.borrow().as_ref() {
            let mut counts = counter.get();
            update(&mut counts);
            counter.set(counts);
        }
    });
}

pub(crate) fn record_object() {
    record(|counts| counts.objects = counts.objects.saturating_add(1));
}

pub(crate) fn record_array() {
    record(|counts| counts.arrays = counts.arrays.saturating_add(1));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Array, Context, Value};

    #[test]
    fn counts_actual_object_and_array_constructor_calls() {
        let mut engine = Context::new();
        let (value, counts) = count_heap_allocations(|| {
            engine
                .eval("const value = {}; const array = []; array.note = value; [value, array]")
                .unwrap()
        });
        assert!(matches!(value, Value::Array(_)));
        // The first evaluation creates the prototypes and Array's unscopables.
        assert_eq!(
            counts,
            HeapAllocationCounts {
                objects: 5,
                arrays: 3
            }
        );
        let (_, counts) = count_heap_allocations(|| {
            assert!(engine.eval("Array(-1)").is_err());
        });
        // The RangeError instance initializes RangeError.prototype and Error.prototype.
        assert_eq!(
            counts,
            HeapAllocationCounts {
                objects: 3,
                arrays: 0,
            }
        );
        let (_, counts) = count_heap_allocations(|| {
            engine.eval("const old = array; old.note").unwrap();
        });
        assert_eq!(counts, HeapAllocationCounts::default());
    }

    #[test]
    fn nested_measurements_restore_the_parent_and_include_inner_calls() {
        let (inner, outer) = count_heap_allocations(|| {
            Array::from_values(Vec::new());
            let (_, inner) = count_heap_allocations(|| {
                Context::new().eval("({})").unwrap();
                Array::from_values(Vec::new());
            });
            Array::from_values(Vec::new());
            inner
        });
        assert_eq!(
            inner,
            HeapAllocationCounts {
                objects: 2,
                arrays: 1
            }
        );
        assert_eq!(
            outer,
            HeapAllocationCounts {
                objects: 2,
                arrays: 3
            }
        );
    }

    #[test]
    fn unwind_restores_the_parent_counter() {
        let (_, outer) = count_heap_allocations(|| {
            Array::from_values(Vec::new());
            let panicked = std::panic::catch_unwind(|| {
                count_heap_allocations(|| {
                    Array::from_values(Vec::new());
                    panic!("stop the inner measurement");
                })
            });
            assert!(panicked.is_err());
            Array::from_values(Vec::new());
        });
        assert_eq!(
            outer,
            HeapAllocationCounts {
                objects: 0,
                arrays: 3
            }
        );
        assert_eq!(
            count_heap_allocations(|| ()).1,
            HeapAllocationCounts::default()
        );
    }

    #[test]
    fn allocations_on_other_threads_do_not_count_in_the_active_scope() {
        let (inner, outer) = count_heap_allocations(|| {
            std::thread::spawn(|| {
                let (_, counts) = count_heap_allocations(|| Array::from_values(Vec::new()));
                counts
            })
            .join()
            .unwrap()
        });
        assert_eq!(
            inner,
            HeapAllocationCounts {
                objects: 0,
                arrays: 1
            }
        );
        assert_eq!(outer, HeapAllocationCounts::default());
    }
}
