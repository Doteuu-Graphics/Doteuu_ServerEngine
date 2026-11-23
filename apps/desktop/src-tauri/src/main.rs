// 배포 빌드에서 Windows 콘솔 창을 띄우지 않음
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    dse_desktop::run();
}
