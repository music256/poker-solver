# Personal Solver — Phase 1 candidate
Windows 10 x64 / Sandy Bridge, Rust DCFR. ใช้หลังจบการเล่นเท่านั้น

แตก ZIP ทั้งหมดก่อนเปิด RUN_BENCHMARK.cmd แล้วส่ง REPORT_PHASE1.txt กลับมาตรวจ
โปรแกรมไม่ต้องติดตั้ง Rust และไม่ใช้ Cloud. ตัวเลขคำนวณมาจาก engine จริง แต่การเทียบ Strategy/EV/Rake กับ solver อ้างอิงยังเป็น Phase 3.

CLI: personal-solver.exe --cli request.json
ใช้ river.json / turn.json เป็นตัวอย่าง solve_spot; copy เป็น custom.json แล้วปรับ input ตามต้องการ
query_solution input: {"solution_id":"<64 hex>","node_path":[],"combo":"AKs","offset":0,"limit":100}
node_path: ["Check","Check","river:Ah"] หรือ ["Bet(1188)","Call","river:Ah"] ตาม available_actions จริง; ตัวเลข action เป็น chips.
manage_solutions input: {"action":"list"} / {"action":"inspect","solution_id":"..."} / {"action":"export","solution_id":"...","destination":"new-folder"} / {"action":"delete","solution_id":"...","confirm":true}
status: {"operation":"manage_solutions","input":{"action":"status"}}
cancel: {"operation":"manage_solutions","input":{"action":"cancel","job_id":"<จาก status>"}}
ส่งคำสั่ง status/cancel ผ่าน CLI process อีกตัวหนึ่งขณะที่กำลัง solve.
EV: decision_point_fold_zero, BB; undefined=null. Frequencies 0..1. Action arrays follow available_actions.
Cache: %LOCALAPPDATA%\PersonalSolver\cache. อย่าโหลด binary จากภายนอกที่ไม่เชื่อถือ. ไม่ลบ solution อัตโนมัติ.
--mcp ยังไม่เปิดใช้ (Phase 2).
Unsigned EXE: use your own CI artifact and SHA256; do not disable security.
