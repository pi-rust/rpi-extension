//! In-process access to EasyTier's existing credential service. No RPC listener.
use super::{INSTANCE_MANAGER, INSTANCE_NAME_ID_MAP};
use easytier::proto::{
    api::instance::{GenerateCredentialRequest, ListCredentialsRequest, RevokeCredentialRequest},
    rpc_types::controller::BaseController,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::ffi::{CStr, c_char};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    Issue,
    List,
    Revoke { id: String },
}

async fn request(request: Request) -> Option<Value> {
    let id = *INSTANCE_NAME_ID_MAP.get("work-node")?;
    let instance = INSTANCE_MANAGER.get_instance_service(&id)?;
    let credentials = instance.get_credential_manage_service();
    let controller = BaseController::default();
    match request {
        Request::Issue => {
            let listed = credentials
                .list_credentials(controller.clone(), ListCredentialsRequest::default())
                .await
                .ok()?;
            if listed.credentials.len() >= 32 {
                return None;
            }
            let grant = credentials
                .generate_credential(
                    controller,
                    GenerateCredentialRequest {
                        ttl_seconds: 30 * 24 * 60 * 60,
                        reusable: Some(false),
                        ..Default::default()
                    },
                )
                .await
                .ok()?;
            if grant.credential_id.is_empty() || grant.credential_secret.is_empty() {
                return None;
            }
            Some(json!({"id": grant.credential_id, "credential": grant.credential_secret}))
        }
        Request::List => {
            let response = credentials
                .list_credentials(controller, ListCredentialsRequest::default())
                .await
                .ok()?;
            Some(json!(
                response
                    .credentials
                    .into_iter()
                    .map(|entry| {
                        json!({"id": entry.credential_id, "expiresAt": entry.expiry_unix})
                    })
                    .collect::<Vec<_>>()
            ))
        }
        Request::Revoke { id } => {
            let revoked = credentials
                .revoke_credential(
                    controller.clone(),
                    RevokeCredentialRequest {
                        credential_id: id.clone(),
                        instance: None,
                    },
                )
                .await
                .ok()?;
            if !revoked.success {
                let current = credentials
                    .list_credentials(controller, ListCredentialsRequest::default())
                    .await
                    .ok()?;
                if current
                    .credentials
                    .iter()
                    .any(|entry| entry.credential_id == id)
                {
                    return None;
                }
            }
            Some(Value::Null)
        }
    }
}

/// # Safety
/// `input` is a live NUL-terminated string. `output` holds `capacity` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn workrpi_easytier_credentials(
    input: *const c_char,
    output: *mut u8,
    capacity: usize,
) -> isize {
    if input.is_null() || output.is_null() || capacity < 8192 {
        return -1;
    }
    let input = unsafe { CStr::from_ptr(input) };
    let Ok(input) = serde_json::from_slice(input.to_bytes()) else {
        return -1;
    };
    // These SDK service methods run in the instance process. The calling native
    // plugin already has a runtime, so use a separate thread for this runtime.
    let result = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().build().ok()?;
        runtime.block_on(request(input))
    })
    .join()
    .ok()
    .flatten();
    let Some(response) = result.and_then(|result| serde_json::to_vec(&result).ok()) else {
        return -1;
    };
    if response.len() > capacity {
        return -1;
    }
    unsafe { std::ptr::copy_nonoverlapping(response.as_ptr(), output, response.len()) };
    response.len() as isize
}
