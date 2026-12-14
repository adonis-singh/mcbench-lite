//! Profiling stubs (profiler feature removed).

/// No-op task timing hook.
#[inline(always)]
pub fn update_running_task(
    _spawned: scheduler::SpawnTime,
    _location: &'static core::panic::Location<'_>,
) {
}

/// No-op task timing hook.
#[inline(always)]
pub fn save_task_timing() {}
