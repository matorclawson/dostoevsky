//! The part of Node-API the addon uses, declared by hand.
//!
//! Node-API is the C interface of Node (`node_api.h`, `js_native_api.h`). Its functions and the layout of their
//! arguments do not change between releases of Node: a function, once added, stays as it is. Every function
//! below has been there since version 6 of the interface (Node 10.20, 12.17 and every release from 14), the
//! version in which the 64-bit whole numbers of JavaScript arrived.
//!
//! Nothing is linked: the Node process that loads the library holds these functions (see `build.rs`).

use std::ffi::{c_char, c_void};

/// The call's environment. Valid for the length of one call from Node.
pub type Env = *mut c_void;
/// A JavaScript value. Valid until the call from Node that received or made it returns.
pub type Value = *mut c_void;
/// The arguments of one call.
pub type CallbackInfo = *mut c_void;
/// `napi_status`: zero is success.
pub type Status = i32;
/// `napi_valuetype`.
pub type ValueType = i32;

pub const OK: Status = 0;

pub const TYPE_UNDEFINED: ValueType = 0;
pub const TYPE_NULL: ValueType = 1;

/// A function JavaScript can call.
pub type Callback = unsafe extern "C" fn(env: Env, info: CallbackInfo) -> Value;
/// Called when the collector lets go of a value made by `napi_create_external`.
pub type Finalize = unsafe extern "C" fn(env: Env, data: *mut c_void, hint: *mut c_void);

extern "C" {
    pub fn napi_get_cb_info(
        env: Env,
        info: CallbackInfo,
        argc: *mut usize,
        argv: *mut Value,
        this_arg: *mut Value,
        data: *mut *mut c_void,
    ) -> Status;
    pub fn napi_create_function(
        env: Env,
        utf8name: *const c_char,
        length: usize,
        cb: Callback,
        data: *mut c_void,
        result: *mut Value,
    ) -> Status;
    pub fn napi_set_named_property(env: Env, object: Value, utf8name: *const c_char, value: Value) -> Status;
    pub fn napi_typeof(env: Env, value: Value, result: *mut ValueType) -> Status;

    pub fn napi_get_value_string_utf8(
        env: Env,
        value: Value,
        buf: *mut c_char,
        bufsize: usize,
        result: *mut usize,
    ) -> Status;
    pub fn napi_get_value_int64(env: Env, value: Value, result: *mut i64) -> Status;
    pub fn napi_get_value_bool(env: Env, value: Value, result: *mut bool) -> Status;
    #[cfg(feature = "test-seam")]
    pub fn napi_get_value_bigint_int64(env: Env, value: Value, result: *mut i64, lossless: *mut bool) -> Status;
    #[cfg(feature = "test-seam")]
    pub fn napi_get_value_bigint_uint64(env: Env, value: Value, result: *mut u64, lossless: *mut bool) -> Status;
    pub fn napi_get_buffer_info(env: Env, value: Value, data: *mut *mut c_void, length: *mut usize) -> Status;
    pub fn napi_get_value_external(env: Env, value: Value, result: *mut *mut c_void) -> Status;

    pub fn napi_create_string_utf8(env: Env, str: *const c_char, length: usize, result: *mut Value) -> Status;
    pub fn napi_create_int64(env: Env, value: i64, result: *mut Value) -> Status;
    pub fn napi_create_bigint_int64(env: Env, value: i64, result: *mut Value) -> Status;
    pub fn napi_create_object(env: Env, result: *mut Value) -> Status;
    pub fn napi_get_null(env: Env, result: *mut Value) -> Status;
    pub fn napi_get_undefined(env: Env, result: *mut Value) -> Status;
    pub fn napi_create_buffer_copy(
        env: Env,
        length: usize,
        data: *const c_void,
        result_data: *mut *mut c_void,
        result: *mut Value,
    ) -> Status;
    pub fn napi_create_external(
        env: Env,
        data: *mut c_void,
        finalize_cb: Option<Finalize>,
        finalize_hint: *mut c_void,
        result: *mut Value,
    ) -> Status;

    pub fn napi_create_error(env: Env, code: Value, msg: Value, result: *mut Value) -> Status;
    pub fn napi_throw(env: Env, error: Value) -> Status;
    pub fn napi_is_exception_pending(env: Env, result: *mut bool) -> Status;
}
