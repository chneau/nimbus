use crate::error::InternalAppError;

pub(crate) fn clear_and_map_exception_to_err(
    env: &mut jni::Env<'_>,
    err: jni::errors::Error,
) -> InternalAppError {
    if matches!(err, jni::errors::Error::JavaException) {
        env.exception_catch()
            .expect_err("Spurious JavaException error with no exception to catch")
    } else {
        err
    }
    .into()
}
