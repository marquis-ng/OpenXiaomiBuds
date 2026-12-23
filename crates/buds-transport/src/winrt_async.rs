//! Bounded-timeout `WinRT` async operation helpers with `Cancel()` on expiration.

use std::time::Duration;

use windows::Foundation::{
    AsyncActionCompletedHandler, AsyncOperationCompletedHandler, IAsyncAction, IAsyncOperation,
};
use windows_core::RuntimeType;

use crate::TransportError;

/// Awaits a `WinRT` `IAsyncAction` up to `timeout`, calling `op.Cancel()` if it expires.
pub(crate) fn await_action_with_timeout(
    op: &IAsyncAction,
    timeout: Duration,
) -> Result<(), TransportError> {
    if timeout.is_zero() {
        let _ = op.Cancel();
        return Err(TransportError::Timeout(0));
    }
    let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
    let handler = AsyncActionCompletedHandler::new(move |_op, _status| {
        let _ = tx.send(());
        Ok(())
    });
    if let Err(e) = op.SetCompleted(&handler) {
        let _ = op.Cancel();
        return Err(TransportError::Platform(e.to_string()));
    }
    match rx.recv_timeout(timeout) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            let _ = op.Cancel();
            return Err(TransportError::Timeout(
                u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            ));
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            let _ = op.Cancel();
            return Err(TransportError::Platform(
                "WinRT async completion handler dropped before firing".to_string(),
            ));
        }
    }
    op.GetResults()
        .map_err(|e| TransportError::Platform(e.to_string()))
}

/// Awaits a `WinRT` `IAsyncOperation<T>` up to `timeout`, calling `op.Cancel()` if it expires.
pub(crate) fn await_op_with_timeout<T: RuntimeType>(
    op: &IAsyncOperation<T>,
    timeout: Duration,
) -> Result<T, TransportError> {
    if timeout.is_zero() {
        let _ = op.Cancel();
        return Err(TransportError::Timeout(0));
    }
    let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
    let handler = AsyncOperationCompletedHandler::<T>::new(move |_op, _status| {
        let _ = tx.send(());
        Ok(())
    });
    if let Err(e) = op.SetCompleted(&handler) {
        let _ = op.Cancel();
        return Err(TransportError::Platform(e.to_string()));
    }
    match rx.recv_timeout(timeout) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            let _ = op.Cancel();
            return Err(TransportError::Timeout(
                u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            ));
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            let _ = op.Cancel();
            return Err(TransportError::Platform(
                "WinRT async completion handler dropped before firing".to_string(),
            ));
        }
    }
    op.GetResults()
        .map_err(|e| TransportError::Platform(e.to_string()))
}
