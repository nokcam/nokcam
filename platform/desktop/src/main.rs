use nokcam_core::motion::{MotionConfig, MotionGrid};
use nokcam_core::platform::ErrorCode;

fn main() {
    println!("nokcam desktop harness v{}", nokcam_core::version());

    let codes = [
        ErrorCode::Net,
        ErrorCode::Tg,
        ErrorCode::Pwr,
        ErrorCode::Perm,
        ErrorCode::Cam,
        ErrorCode::Mem,
        ErrorCode::Time,
        ErrorCode::Spk,
        ErrorCode::Boot,
        ErrorCode::Aud,
        ErrorCode::Tun,
        ErrorCode::Sec,
        ErrorCode::Upd,
    ];
    print!("Каталог неполадок:");
    for code in codes {
        print!(" {}", code.as_str());
    }
    println!();

    // Синтетический сценарий: пустая комната, затем в кадре появляется человек.
    let mut grid = MotionGrid::new(MotionConfig::default());
    let empty = vec![100u8; 160 * 90];
    for step in 0..3 {
        let res = grid
            .process_frame(&empty, 160, 90)
            .expect("корректный кадр 160x90");
        println!("шаг {step} (пусто): движение = {}", res.is_motion);
    }

    let mut with_person = empty.clone();
    for y in 20..70 {
        for x in 60..100 {
            with_person[y * 160 + x] = 235;
        }
    }
    let res = grid
        .process_frame(&with_person, 160, 90)
        .expect("корректный кадр 160x90");
    println!(
        "человек в кадре: движение = {}, изменено клеток = {:.1}%",
        res.is_motion,
        res.changed_ratio * 100.0
    );
}
