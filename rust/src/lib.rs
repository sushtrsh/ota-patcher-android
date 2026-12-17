mod bspatch;
mod payload;
mod proto;

use jni::objects::{JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jstring};
use jni::JNIEnv;
use payload::PayloadSource;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

#[no_mangle]
pub extern "system" fn Java_com_otapatcher_app_NativeBridge_inspectPayload<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    input_path: JString<'local>,
) -> jstring {
    let path_str: String = match env.get_string(&input_path) {
        Ok(s) => s.into(),
        Err(e) => return new_jstring(&mut env, &format!("ERROR: {e}")),
    };

    let result = match PayloadSource::open(Path::new(&path_str)) {
        Ok(src) => src.inspect_string(),
        Err(e) => format!("ERROR: {e:#}"),
    };

    new_jstring(&mut env, &result)
}

#[no_mangle]
pub extern "system" fn Java_com_otapatcher_app_NativeBridge_patchPartitions<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    input_path: JString<'local>,
    old_dir: JString<'local>,
    out_dir: JString<'local>,
    partitions_csv: JString<'local>,
    skip_verify: jboolean,
    jobs: jint,
    callback: JObject<'local>,
) -> jstring {
    let input_str: String = match env.get_string(&input_path) {
        Ok(s) => s.into(),
        Err(e) => return new_jstring(&mut env, &format!("ERROR: {e}")),
    };
    let old_str: String = match env.get_string(&old_dir) {
        Ok(s) => s.into(),
        Err(e) => return new_jstring(&mut env, &format!("ERROR: {e}")),
    };
    let out_str: String = match env.get_string(&out_dir) {
        Ok(s) => s.into(),
        Err(e) => return new_jstring(&mut env, &format!("ERROR: {e}")),
    };
    let parts_str: String = match env.get_string(&partitions_csv) {
        Ok(s) => s.into(),
        Err(e) => return new_jstring(&mut env, &format!("ERROR: {e}")),
    };

    let jvm = match env.get_java_vm() {
        Ok(vm) => vm,
        Err(e) => return new_jstring(&mut env, &format!("ERROR: {e}")),
    };
    let cb_ref = match env.new_global_ref(callback) {
        Ok(r) => r,
        Err(e) => return new_jstring(&mut env, &format!("ERROR: {e}")),
    };
    let cb_lock = Mutex::new(());

    let old_opt = if old_str.trim().is_empty() {
        None
    } else {
        Some(Path::new(&old_str))
    };

    let filter: Option<HashSet<String>> = if parts_str.trim().is_empty() {
        None
    } else {
        Some(
            parts_str
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        )
    };

    let res = PayloadSource::open(Path::new(&input_str)).and_then(|src| {
        src.patch_all(
            old_opt,
            Path::new(&out_str),
            filter.as_ref(),
            skip_verify != 0,
            jobs.max(1) as usize,
            |msg, done, total| {
                let _guard = cb_lock.lock();
                if let Ok(mut thread_env) = jvm.attach_current_thread() {
                    if let Ok(jmsg) = thread_env.new_string(msg) {
                        let _ = thread_env.call_method(
                            &cb_ref,
                            "onProgress",
                            "(Ljava/lang/String;II)V",
                            &[
                                JValue::Object(&jmsg),
                                JValue::Int(done as jint),
                                JValue::Int(total as jint),
                            ],
                        );
                    }
                }
            },
        )
    });

    let msg = match res {
        Ok(s) => s,
        Err(e) => format!("ERROR: {e:#}"),
    };
    new_jstring(&mut env, &msg)
}

fn new_jstring(env: &mut JNIEnv<'_>, s: &str) -> jstring {
    env.new_string(s)
        .map(|js| js.into_raw())
        .unwrap_or(std::ptr::null_mut())
}
