# รายงานการพัฒนา Personal Solver Phase 4B

รุ่นเป้าหมาย v0.3.0 ใช้ baseline `phase4a-flop` commit `214b39f4eb98473478500a4b40ef8c70c61258d7` และ postflop-solver 0.1.0 commit `9d1509fe5077d019825f833eed04b16d342dfda1`

## การเปลี่ยนแปลง

- `list_ranges` ตรวจ schema และแสดงที่มาของชาร์จ ค้นหาจากชื่อ spot ในชาร์จที่เลือก และแบ่งหน้าผลการค้นหา
- `prepare_spot` คูณความถี่ดิบทุกขั้นของผู้เล่นแต่ละฝั่ง ตัดเฉพาะไพ่บนบอร์ด แยกจำนวน Physical combos จากผลรวม Weighted combos และตรวจผลด้วย parser ของ Engine ความถี่ในรายงานใช้ f64 ส่วนค่าที่ส่ง Engine ใช้ f32
- การ Override ใช้การแทน Final Weight ระดับ Hand class หลังคูณความถี่ พร้อมบันทึกเหตุผลและน้ำหนักก่อนกับหลัง การตรวจ Combo ที่น้ำหนักเป็นศูนย์คืนคำเตือนและรักษา Prepared Range ไว้
- `solve_spot` รองรับ `prepared_range_id` และ Manual Mode เดิม ระบบตรวจ SHA-256 ของไฟล์ปัจจุบัน ตรวจ checksum ของ metadata และตรวจบอร์ดก่อนเริ่มงาน รักษาลำดับ Turn และ River และใช้รหัส cache คนละชุดตามที่มาของ Range และการ Override
- Prepared cache อยู่ใต้ `%LOCALAPPDATA%\PersonalSolver\prepared-ranges-v1` เขียนไฟล์แบบ atomic มีเพดาน 256 รายการและ 128 KiB ต่อรายการ เมื่อเต็มจะนำรายการที่ถูกเขียนเก่าสุดออก ระบบตรวจข้อมูลต้นทางทุกครั้งที่ใช้ ID

## หลักฐานและการตรวจรับ

| รายการ | หลักฐาน |
|---|---|
| Baseline | SHA ตรงกับหัว branch `phase4a-flop` ที่ตรวจสอบก่อนสร้าง branch |
| Windows x64, Rust 1.85.1, Sandy Bridge และ Static CRT | ดูสถานะ workflow `build-phase4b.yml` และ `BUILD.txt` ใน artifact ของ commit นั้น |
| Public CI | รัน regression เดิมและการทดสอบ Phase 4B ด้วยข้อมูลสังเคราะห์ |
| ชาร์จจริงและ Golden F03.1 / F01.5 | ผลการตรวจรับและ benchmark จัดเก็บในรายงานบนเครื่องผู้ใช้ |
| Native/WASM numerical parity | NOT RUN ตามขอบเขต Phase 4B |

Public artifact ใช้รายการไฟล์ที่ระบุใน workflow ข้อมูลชาร์จจริง, Prepared metadata, ผลทดสอบจริง และ benchmark ที่มี Range จริงอยู่ในเครื่องผู้ใช้เท่านั้น
