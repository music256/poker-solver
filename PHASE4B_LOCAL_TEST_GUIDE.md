# คู่มือติดตั้งและตรวจรับ Personal Solver Phase 4B

ใช้ Windows x64 build จาก workflow ของ branch `phase4b-ranges` เทียบ SHA-256 ของ EXE กับ `SHA256.txt` และเทียบ commit กับ `BUILD.txt` ก่อนติดตั้ง แยกโฟลเดอร์จาก Phase 4A เพื่อให้เปิดใช้แต่ละรุ่นได้อิสระ

## ติดตั้งไฟล์ Range

แตก ZIP ในโฟลเดอร์ที่ต้องการ แล้วเปิด PowerShell ในโฟลเดอร์นั้น

```powershell
$install = (Get-Location).Path
$charts = Join-Path $install 'ranges'
$source = 'C:\path\to\original-range-files'
New-Item -ItemType Directory -Force $charts | Out-Null
Copy-Item -LiteralPath (Join-Path $source 'n8_rc_100bb_v1.0.json') -Destination $charts
Copy-Item -LiteralPath (Join-Path $source 'n8_rc_200bb_v1.1.json') -Destination $charts
Copy-Item -LiteralPath .\range-config.example.json -Destination (Join-Path $charts 'range-config.json')
$env:PERSONAL_SOLVER_RANGES_DIR = $charts
$env:LOCALAPPDATA = Join-Path $install 'local-data-phase4b'
New-Item -ItemType Directory -Force $env:LOCALAPPDATA | Out-Null
Get-FileHash -LiteralPath .\personal-solver.exe -Algorithm SHA256
Get-Content -LiteralPath .\SHA256.txt
```

เมื่อกำหนด `PERSONAL_SOLVER_RANGES_DIR` โปรแกรมจะใช้โฟลเดอร์ที่ระบุ หากเว้นค่านี้ โปรแกรมจะใช้ `ranges` ข้าง EXE หากสลับชาร์จ ให้คัดลอกไฟล์เวอร์ชันใหม่เข้าโฟลเดอร์เดียวกัน เปลี่ยนค่า `file` ใน `range-config.json` แล้วเปิด MCP Server ใหม่ ใช้ `list_ranges` ยืนยัน Version และ SHA-256 แล้วสร้าง Prepared Range ใหม่สำหรับชาร์จเวอร์ชันนั้น

## เชื่อมต่อ Codex Local MCP

เพิ่ม STDIO MCP Server ชื่อ `personal-solver-phase4b` โดยกำหนดคำสั่งเป็น path เต็มของ `personal-solver.exe` และอาร์กิวเมนต์ `--mcp` กำหนดค่า environment ให้กระบวนการ MCP ตามตัวอย่าง TOML โดยปรับ path ให้ตรงกับโฟลเดอร์ที่แตกไฟล์ `LOCALAPPDATA` ที่แยกไว้จะทำให้ Phase 4B ใช้ cache คนละโฟลเดอร์กับ Phase 4A [เอกสารการตั้งค่า MCP ของ Codex](https://learn.chatgpt.com/docs/extend/mcp?surface=cli)

```toml
[mcp_servers.personal-solver-phase4b]
command = 'C:\PersonalSolver\Phase4B\personal-solver.exe'
args = ['--mcp']

[mcp_servers.personal-solver-phase4b.env]
PERSONAL_SOLVER_RANGES_DIR = 'C:\PersonalSolver\Phase4B\ranges'
LOCALAPPDATA = 'C:\PersonalSolver\Phase4B\local-data-phase4b'
```

เปิด Codex บนเครื่องนี้และตรวจว่าเห็น `list_ranges`, `prepare_spot`, `solve_spot`, `query_solution` และ `manage_solutions`

1. เรียก `list_ranges` ด้วย `{}` แล้วตรวจสถานะ `valid` ทั้งสองชุด ค้นหาด้วย `{"range_set":"200bb","search":"BB vs BTN","include_spots":true}` คัดลอกชื่อ spot จากผลค้นหาเมื่อทำคำขอใหม่
2. เรียก `prepare_spot` ด้วยออบเจ็กต์ `prepare` ในรายการที่ต้องการจาก `golden-manifest.json` ฉบับ local เก็บ `prepared_range_id` และตรวจ `statistics`, `inspected_combos` และ `warnings`
3. ส่ง `prepared_range_id` ให้ `solve_spot` พร้อม Board, Pot, Stack หลัง Preflop, Rake, Tree และ Settings สำหรับมือนั้น ส่ง `ranges` และ `range_source` เฉพาะเมื่อใช้ Manual Mode
4. อ่านผลด้วย `manage_solutions` โดยใช้ `{"action":"job_status","job_id":"<job_id>"}` จากนั้นใช้ `query_solution` กับ `solution_id` และ `node_path: []` และติดตามผลของ Query ด้วย Job ID เช่นเดียวกัน
5. ปิด Codex เพื่อหยุดกระบวนการ STDIO แล้วเปิดใหม่ด้วย EXE, `PERSONAL_SOLVER_RANGES_DIR` และ `LOCALAPPDATA` เดิม ส่ง Prepared Range ID เก่ากับบอร์ดเดิมอีกครั้ง
6. เมื่อต้องการทดสอบ Override เปิดใช้งานโดยชัดเจน เช่น `{"enabled":true,"mode":"replace_final_weight","reason":"ทดสอบการแทน Final Weight บนเครื่อง","ip":{"A7s":0.25}}` ใต้ `range_override` แล้วตรวจน้ำหนักก่อนและหลังใน `override_audit` และตรวจว่า Prepared Range ID ต่างจากกรณีปกติ

## รัน Golden Tests บนเครื่อง

วาง `golden-manifest.json` ฉบับ private ในโฟลเดอร์ `local-only` แล้วเรียกคำสั่งจากโฟลเดอร์ที่แตก ZIP

```powershell
python .\test-local.py --exe .\personal-solver.exe --ranges-dir .\ranges --manifest .\local-only\golden-manifest.json --output-dir .\local-only
```

ผลทดสอบตรวจ SHA-256, ทุก record, ค่า Golden, การเปิด MCP ใหม่ และการสลับ mapping ด้วยสำเนาในโฟลเดอร์ชั่วคราว การเปรียบเทียบ Golden ใน Range Manager ใช้ tolerance ที่ `0.000001` หากมี JSON คำขอ solve ของ F01.5 พร้อมค่าต้นฉบับ ให้เพิ่ม `--solve-template .\local-only\f01.5-original-solve.json` เพื่อสร้าง benchmark ที่มี Pot, Stack และ Tree ของต้นฉบับ ชุดทดสอบจะสร้าง `corrected-f01.5-benchmark.json` ในโฟลเดอร์ที่ระบุและเก็บรายละเอียด Range ไว้ในเครื่อง
