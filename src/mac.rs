//! Desktop hosts are capabilities assigned to a web view at creation. The page
//! cannot select a transport, request a path, or supply a raw read operation.
#[cfg(any(target_os = "macos", test))]
mod assets;
#[cfg(any(target_os = "macos", test))]
mod bridge;
#[cfg(target_os = "macos")]
mod native;
#[cfg(target_os = "macos")]
mod live;
#[cfg(target_os = "macos")]
pub(crate) mod choose;
#[cfg(target_os = "macos")]
mod objc;
#[cfg(target_os = "macos")]
mod tasks;

pub fn run(has_folder: bool, has_host: bool) -> crate::Result<()> {
    if !has_folder && !has_host {
        return Err("missing");
    }
    #[cfg(target_os = "macos")]
    return native::run(has_folder, has_host);
    #[cfg(not(target_os = "macos"))]
    Err("unavailable")
}

#[cfg(target_os = "macos")]
mod intake;
#[cfg(target_os = "macos")]
mod publish;
#[cfg(target_os = "macos")]
mod tags;
