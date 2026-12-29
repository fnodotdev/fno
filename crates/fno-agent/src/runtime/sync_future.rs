use std::future::Future;

pub(crate) fn run<F>(future: F) -> Option<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    fn on_runtime<F: Future>(future: F) -> Option<F::Output> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        Some(runtime.block_on(future))
    }

    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::spawn(move || on_runtime(future)).join().ok()?
    } else {
        on_runtime(future)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn completes_inside_and_outside_a_runtime() {
        assert_eq!(super::run(async { 42 }), Some(42));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            assert_eq!(super::run(async { 43 }), Some(43));
        });
    }
}
