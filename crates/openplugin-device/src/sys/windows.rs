//! Windows: WASAPI. Only Windows work edits this file; see `sys/mod.rs`.

use std::sync::Arc;

use crate::stream::{BuildInput, BuildOutput, Status};
use crate::{DeviceError, DeviceInfo, StreamFormat, StreamRequest};

pub(crate) struct Stream;

pub(crate) fn outputs() -> Result<Vec<DeviceInfo>, DeviceError> {
    Err(DeviceError::NoSystem)
}

pub(crate) fn inputs() -> Result<Vec<DeviceInfo>, DeviceError> {
    Err(DeviceError::NoSystem)
}

pub(crate) fn open_output(_request: &StreamRequest, _status: Arc<Status>, _build: BuildOutput<'_>) -> Result<(Stream, StreamFormat), DeviceError> {
    Err(DeviceError::NoSystem)
}

pub(crate) fn open_input(_request: &StreamRequest, _status: Arc<Status>, _build: BuildInput<'_>) -> Result<(Stream, StreamFormat), DeviceError> {
    Err(DeviceError::NoSystem)
}
