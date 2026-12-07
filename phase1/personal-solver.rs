// SPDX-License-Identifier: AGPL-3.0-or-later
#![recursion_limit = "256"]
use postflop_solver::*;
mod range_manager;
mod hand_history;
#[cfg(target_os = "linux")]
#[path = "linux_runtime/mod.rs"]
mod linux_runtime;
#[cfg(target_os = "linux")]
use linux_runtime::{available, memory, root, supervise_cancel};
#[cfg(windows)]
const BUILD_TARGET: &str = "x86_64-pc-windows-msvc/sandybridge";
#[cfg(target_os = "linux")]
const BUILD_TARGET: &str = concat!("linux-", env!("PERSONAL_SOLVER_LINUX_ARCH"));
use serde_json::{Value,json};
use sha2::{Sha256,Digest};
use std::{fs,io::{self,Read,Write,BufRead},path::{Path,PathBuf},time::{Instant,Duration},sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}}};
#[cfg(windows)]
use std::{os::windows::io::AsRawHandle, process::{Command, Stdio}};
#[cfg(windows)]
use windows_sys::Win32::{Foundation::CloseHandle,System::{JobObjects::*,SystemInformation::{GlobalMemoryStatusEx,MEMORYSTATUSEX},ProcessStatus::{GetProcessMemoryInfo,PROCESS_MEMORY_COUNTERS},Threading::{GetCurrentProcess,CreateMutexW,WaitForSingleObject,ReleaseMutex,CreateEventW,OpenEventW,SetEvent,EVENT_MODIFY_STATE}}};
const ENGINE:&str="9d1509fe5077d019825f833eed04b16d342dfda1";
const MIB:u64=1048576;
const QUOTA:u64=4096*MIB;
type R<T>=Result<T,String>;
fn fail(s:&str)->String{s.into()}
#[cfg(windows)]
fn available()->R<u64>{unsafe{let mut m:MEMORYSTATUSEX=std::mem::zeroed();m.dwLength=std::mem::size_of::<MEMORYSTATUSEX>() as u32;if GlobalMemoryStatusEx(&mut m)==0{Err(fail("SAFETY_GUARD_UNAVAILABLE"))}else{Ok(m.ullAvailPhys)}}}
#[cfg(windows)]
fn memory()->R<(usize,usize,usize)>{unsafe{let mut m:PROCESS_MEMORY_COUNTERS=std::mem::zeroed();m.cb=std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;if GetProcessMemoryInfo(GetCurrentProcess(),&mut m,m.cb)==0{Err(fail("SAFETY_GUARD_UNAVAILABLE"))}else{Ok((m.PeakWorkingSetSize,m.PeakPagefileUsage,m.PagefileUsage))}}}
#[cfg(windows)]
fn root()->R<PathBuf>{let p=PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA missing")?).join("PersonalSolver").join("cache");fs::create_dir_all(&p).map_err(err)?;Ok(p)}
fn err(e:impl std::fmt::Display)->String{e.to_string()}
fn read(p:&Path)->R<Value>{let f=fs::File::open(p).map_err(err)?;if f.metadata().map_err(err)?.len()>16*MIB{return Err(fail("INVALID_INPUT: JSON too large"));}serde_json::from_reader(f).map_err(err)}
fn write(p:&Path,v:&Value)->R<()>{let mut f=fs::File::create(p).map_err(err)?;serde_json::to_writer_pretty(&mut f,v).map_err(err)?;f.sync_all().map_err(err)}
fn digest(v:&Value)->R<String>{Ok(format!("{:x}",Sha256::digest(serde_json::to_vec(v).map_err(err)?)))}
fn solve_input_hash(input: &Value) -> R<String> {
    digest(&json!({"engine_commit": ENGINE, "format": "phase1-native-v1", "input": input}))
}
fn filehash(p:&Path)->R<String>{let mut f=fs::File::open(p).map_err(err)?;let mut h=Sha256::new();let mut b=[0;65536];loop{let n=f.read(&mut b).map_err(err)?;if n==0{break}h.update(&b[..n]);}Ok(format!("{:x}",h.finalize()))}
fn text(v:&Value)->R<&str>{v.as_str().ok_or_else(||fail("INVALID_INPUT: expected string"))}
fn number(v:&Value,min:f64,max:f64)->R<f64>{v.as_f64().filter(|x|x.is_finite()&&*x>=min&&*x<=max).ok_or_else(||fail("INVALID_INPUT: numeric bounds"))}
fn integer(v:&Value,min:u64,max:u64)->R<u64>{v.as_u64().filter(|x|*x>=min&&*x<=max).ok_or_else(||fail("INVALID_INPUT: integer bounds"))}
fn chips(v:&Value,min:f64)->R<i32>{let n=number(v,min,1000000.)?*100.;if (n-n.round()).abs()>1e-6{return Err(fail("INVALID_INPUT: BB resolution is 0.01"));}Ok(n.round() as i32)}
fn weighted(s:&str)->R<Range>{if s.len()>20000{return Err(fail("INVALID_INPUT: range too long"))}let mut seen=vec![false;1326];let mut out=vec![0f32;1326];for token in s.split(','){let t=token.trim();let (hand,w)=match t.split_once(':'){Some((h,w))=>(h,w.parse::<f32>().map_err(err)?),None=>(t,1.)};if !w.is_finite()||!(0.0..=1.0).contains(&w){return Err(fail("INVALID_INPUT: range weight"))}let r:Range=hand.parse().map_err(err)?;for (i,&a) in r.raw_data().iter().enumerate(){if a>0.{if seen[i]{return Err(fail("INVALID_INPUT: overlapping range tokens"))}seen[i]=true;out[i]=w*a;}}}Range::from_raw_data(&out)}
fn size(v:&Value)->R<String>{let a=v.as_array().ok_or("INVALID_INPUT: size array required")?;if a.len()>8{return Err(fail("INVALID_INPUT: maximum eight sizes"))}let mut s=Vec::new();for x in a{let t=text(x)?;if t.len()>32||t.is_empty()||t.contains(','){return Err(fail("INVALID_INPUT: size token"))}s.push(t)}Ok(s.join(","))}
fn pair(v:&Value)->R<BetSizeOptions>{BetSizeOptions::try_from((size(&v["bet"])?.as_str(),size(&v["raise"])?.as_str()))}
fn resolve(v:&Value)->R<(Value,CardConfig,TreeConfig,u32,f64,f32,Option<bool>)>{
 if text(&v["schema_version"])?!="1.0"{return Err(fail("INVALID_INPUT: schema"))}
 let street=text(&v["street"])?;let (state, length)=match street {
  "flop" => (BoardState::Flop, 3),
  "turn" => (BoardState::Turn, 4),
  "river" => (BoardState::River, 5),
  _ => return Err(fail("INVALID_INPUT: street")),
 };
 let river=state==BoardState::River;
 let a=v["board"].as_array().ok_or("INVALID_INPUT: board")?;if a.len()!=length{return Err(fail("INVALID_INPUT: board length"))}
 let mut board=Vec::new();let mut mask=0u64;for c in a{let id=card_from_str(text(c)?)?;if id>=52||mask&(1<<id)!=0{return Err(fail("INVALID_INPUT: duplicate card"))}mask|=1<<id;board.push(id);}
 let prepared=v.get(range_manager::PROVENANCE_FIELD).is_some();
 let parse_range = |key: &str| -> R<Range> {
  let range = text(&v["ranges"][key])?;
  if prepared { range.parse::<Range>() } else { weighted(range) }
 };
 let ranges=[parse_range("oop")?,parse_range("ip")?];let h0=ranges[0].get_hands_weights(mask).0;let h1=ranges[1].get_hands_weights(mask).0;
 if !h0.iter().any(|&(a,b)|h1.iter().any(|&(c,d)|a!=c&&a!=d&&b!=c&&b!=d)){return Err(fail("INVALID_INPUT: no compatible combos"))}
 let mut flop=[board[0],board[1],board[2]];flop.sort_unstable();let cards=CardConfig{range:ranges,flop,turn:board.get(3).copied().unwrap_or(NOT_DEALT),river:if river{board[4]}else{NOT_DEALT}};
 let pot=chips(&v["starting_pot_bb"],0.01)?;let stack=chips(&v["effective_stack_bb"],0.01)?;
 let rate=number(&v["rake"]["rate"],0.,1.)?;let cap=chips(&v["rake"]["cap_bb"],0.)?;
 let source=text(&v["range_source"])?;
 if (prepared && source!="prepared") || (!prepared && !["benchmark","reference_solver","assumed","manual"].contains(&source)){
  return Err(fail("INVALID_INPUT: range_source"))
 }
 let t=&v["tree"];let turn=if river{Default::default()}else{[pair(&t["turn"]["oop"])?,pair(&t["turn"]["ip"])?]};
 let flop_sizes=if state==BoardState::Flop {
  [pair(&t["flop"]["oop"])?,pair(&t["flop"]["ip"])?]
 } else { Default::default() };
 let turn_donk=if state==BoardState::Flop && !t["turn"]["donk"].is_null() {
  Some(DonkSizeOptions::try_from(size(&t["turn"]["donk"])?.as_str())?)
 } else { None };
 let r=[pair(&t["river"]["oop"])?,pair(&t["river"]["ip"])?];
 let donk=if river||t["river"]["donk"].is_null(){None}else{Some(DonkSizeOptions::try_from(size(&t["river"]["donk"])?.as_str())?)};
 let config=TreeConfig{initial_state:state,starting_pot:pot,effective_stack:stack,rake_rate:rate,rake_cap:cap as f64,flop_bet_sizes:flop_sizes,turn_bet_sizes:turn,river_bet_sizes:r,turn_donk_sizes:turn_donk,river_donk_sizes:donk,add_allin_threshold:number(&t["add_allin_threshold"],0.,10.)?,force_allin_threshold:number(&t["force_allin_threshold"],0.,10.)?,merging_threshold:number(&t["merging_threshold"],0.,1.)?};
 let s=&v["settings"];let max=integer(&s["max_iterations"],1,100000)? as u32;let limit=number(&s["time_limit_s"],0.001,3600.)?;let pct=number(&s["target_pct_pot"],0.000001,100.)?;let compression=match &s["compression"] {
  Value::Bool(value) => Some(*value),
  Value::String(mode) if mode=="auto" => None,
  _ => return Err(fail("INVALID_INPUT: compression must be boolean or auto")),
 };
 Ok((v.clone(),cards,config,max,limit,(pct*pot as f64/100.) as f32,compression))
}
fn valid_id(id:&str)->R<()>{if id.len()==64&&id.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase()){Ok(())}else{Err(fail("INVALID_INPUT: solution_id"))}}
fn total_size(p:&Path)->R<u64>{let mut n=0u64;for e in fs::read_dir(p).map_err(err)?{let e=e.map_err(err)?;let t=e.file_type().map_err(err)?;if t.is_dir(){n=n.saturating_add(total_size(&e.path())?)}else if t.is_file(){n=n.saturating_add(e.metadata().map_err(err)?.len())}}Ok(n)}
fn verify(p:&Path,id:&str)->R<Value>{let m=read(&p.join("meta.json"))?;if m["solution_id"]!=id||m["engine_commit"]!=ENGINE||m["schema_version"]!="1.0"{return Err(fail("CACHE_CORRUPTED: identity"))}for name in ["input.json","summary.json","solution.bin","tree.json"]{if m["checksums"][name]!=filehash(&p.join(name))?{return Err(fail("CACHE_CORRUPTED: checksum"))}}Ok(read(&p.join("summary.json"))?)}
fn read_solution(p: &Path, id: &str) -> R<(Value, Value, Value)> {
    let summary = verify(p, id)?;
    let input = read(&p.join("input.json"))?;
    let provenance = range_manager::solution_provenance(&input)?;
    if provenance["status"] == "verified"
        && (summary["input_hash"] != solve_input_hash(&input)?
            || summary["solution_id"] != id
            || summary["prepared_range_id"] != provenance["prepared_range_id"])
    {
        return Err(fail("CACHE_CORRUPTED: provenance identity"));
    }
    Ok((summary, input, provenance))
}
fn inspect_solution(p: &Path, id: &str) -> R<Value> {
    let (mut summary, _, provenance) = read_solution(p, id)?;
    summary["range_provenance"] = provenance;
    Ok(summary)
}
fn dump(tree:&mut ActionTree,path:&mut Vec<String>,rows:&mut Vec<Value>)->R<()>{if tree.is_terminal_node(){return Ok(())}let actions=tree.available_actions().to_vec();rows.push(json!({"path":path,"chance_before":tree.is_chance_node(),"actions":actions.iter().map(|a|format!("{a:?}")).collect::<Vec<_>>()}));for a in actions{tree.play(a)?;path.push(format!("{a:?}"));dump(tree,path,rows)?;path.pop();tree.undo()?;}Ok(())}
const RAM_BUFFER:u64=32*MIB;
fn check_ram(stage:&str, additional:u64, budget:u64, commit:u64) -> R<()> {
 let avail=available()?;
 // An explicitly smaller allocation ceiling is useful on shared machines.
 let ceiling=std::env::var("PERSONAL_SOLVER_ALLOCATION_CAP_BYTES").ok()
  .and_then(|value|value.parse::<u64>().ok()).unwrap_or(u64::MAX);
 let effective=avail.min(budget.saturating_sub(commit)).min(ceiling);
 if additional.saturating_add(RAM_BUFFER)>effective {
  return Err(format!("MEMORY_BUDGET_EXCEEDED: {stage}; available_bytes={avail}; estimated_additional_bytes={additional}; buffer_bytes={RAM_BUFFER}; effective_budget_bytes={effective}; try 16-bit compression or a smaller tree"));
 }
 Ok(())
}
fn progress_file(id:&str, suffix:&str)->R<PathBuf> {
 if id.is_empty() || id.len()>100 || !id.bytes().all(|byte|byte.is_ascii_alphanumeric() || byte==b'-') {
  return Err(fail("INVALID_INPUT: worker job identity"));
 }
 Ok(root()?.join(format!(".{id}.{suffix}")))
}
fn publish_progress(path:&Path, value:&Value)->R<()> {
 let temporary=path.with_extension("progress-tmp");
 write(&temporary,value)?;
 fs::rename(temporary,path).map_err(err)
}
fn cached_converged(cache:&Path,id:&str)->R<Option<Value>> {
 let entry=cache.join(id);
 if !entry.exists(){return Ok(None)}
 let mut summary=verify(&entry,id)?;
 if summary["target_reached"]!=true {return Ok(None)}
 summary["cache_hit"]=json!(true);
 Ok(Some(summary))
}
fn solve(v:&Value,budget:u64,job_id:&str)->R<Value>{
 let (input,cards,config,max,limit,target,requested)=resolve(v)?;
 let input_hash=solve_input_hash(&input)?;let cache=root()?;let dest=cache.join(&input_hash);
 let mut converged_id=input_hash.clone();
 if dest.exists() {
  let mut result=verify(&dest,&input_hash)?;
  if result["target_reached"]==true {
   result["cache_hit"]=json!(true);
   return Ok(result);
  }
  converged_id=digest(&json!({"input_hash":input_hash,"converged":true}))?;
 }
 if let Some(result)=cached_converged(&cache,&converged_id)? { return Ok(result); }
 let progress_path=progress_file(job_id,"progress")?;
 let stop_path=progress_file(job_id,"stop")?;
 let started=Instant::now();
 let warnings=if config.force_allin_threshold>0.30 {
  vec!["Force all-in exceeds 30% of the pot after a hypothetical call."]
 } else { Vec::new() };
 check_ram("before tree",0,budget,memory()?.2 as u64)?;
 let t=Instant::now();let tree=ActionTree::new(config.clone())?;let mut game=PostFlopGame::with_config(cards,tree)?;let build=t.elapsed().as_secs_f64()*1000.;
 let (normal,compressed)=game.memory_usage();// Engine totals include resident tree data. The difference is the exact compressed storage size.
 let compressed_storage=normal.saturating_sub(compressed);
 let normal_storage=compressed_storage.saturating_mul(2);
 let commit=memory()?.2 as u64;
 let compression=match requested {
  Some(mode) => mode,
  None => check_ram("uncompressed storage",normal_storage,budget,commit).is_err(),
 };
 if requested.is_none() {
  converged_id=digest(&json!({"input_hash":input_hash,"actual_compression":compression}))?;
  if let Some(result)=cached_converged(&cache,&converged_id)? {return Ok(result);}
 }
 let (estimate,additional)=if compression {(compressed,compressed_storage)} else {(normal,normal_storage)};
 check_ram("before storage allocation",additional,budget,commit)
  .map_err(|message|format!("{message}; estimate_32_bit_bytes={normal}; estimate_16_bit_bytes={compressed}"))?;
 let t=Instant::now();game.allocate_memory(compression);let allocation=t.elapsed().as_secs_f64()*1000.;
 let t=Instant::now();let mut done=0;let mut exp=compute_exploitability(&game);let mut history=vec![json!({"iteration":0,"chips":exp})];
 let mut measured_at=0;
 let progress=|done:u32, measured_at:u32, exp:f32| json!({
  "iteration":done,"exploitability_iteration":measured_at,
  "exploitability_chips":exp,"exploitability_bb":exp/100.,
  "exploitability_pct_pot":100.*exp/config.starting_pot as f32,
  "elapsed_seconds":started.elapsed().as_secs_f64(),
  "target_pct_pot":input["settings"]["target_pct_pot"],"target_chips":target,
  "max_iterations":max,"requested_compression":input["settings"]["compression"],
  "compression":compression,"actual_compression":if compression {"int16"} else {"float32"},"estimated_memory_bytes":estimate,
  "estimate_32_bit_bytes":normal,"estimate_16_bit_bytes":compressed,"warnings":warnings
 });
 let mut last_report=Instant::now();
 publish_progress(&progress_path,&progress(done,measured_at,exp))?;
 let stop=loop {
  if !exp.is_finite(){return Err(fail("WORKER_CRASH: nonfinite exploitability"))}
  if exp<=target {break "TARGET_REACHED"}
  if stop_path.exists() {break "MANUAL_STOP"}
  if done>=max {break "MAX_ITERATIONS_REACHED"}
  if started.elapsed().as_secs_f64()>=limit {break "TIME_LIMIT_REACHED"}
  solve_step(&game,done);
  done+=1;
  if done%10==0 {
   exp=compute_exploitability(&game);
   measured_at=done;
   history.push(json!({"iteration":done,"chips":exp}));
  }
  if last_report.elapsed()>=Duration::from_millis(250) {
   publish_progress(&progress_path,&progress(done,measured_at,exp))?;
   last_report=Instant::now();
  }
 };
 if measured_at!=done {
  exp=compute_exploitability(&game);
  measured_at=done;
  history.push(json!({"iteration":done,"chips":exp}));
 }
 if !exp.is_finite(){return Err(fail("WORKER_CRASH: nonfinite final exploitability"))}
 let final_progress=progress(done,measured_at,exp);
 publish_progress(&progress_path,&final_progress)?;
 let solve_ms=t.elapsed().as_secs_f64()*1000.;
 check_ram("before finalization",0,budget,memory()?.2 as u64)?;
 finalize(&mut game);
 game.set_target_storage_mode(BoardState::River)?;
 let partial=exp>target;
 // Preserve legacy reads and use distinct immutable identities for partial results.
 let id=if partial {
  digest(&json!({"input_hash":input_hash,"partial":true,"actual_compression":compression,"job_id":job_id}))?
 } else {converged_id};
 let dest=cache.join(&id);
 let tmp=cache.join(format!(".pending-{}",std::process::id()));fs::create_dir(&tmp).map_err(err)?;
 let result=(||->R<Value>{
 write(&tmp.join("input.json"),&input)?;
 save_data_to_file(&game,&id,tmp.join("solution.bin"),None)?;
 let mut audit=ActionTree::new(config.clone())?;let mut rows=Vec::new();dump(&mut audit,&mut Vec::new(),&mut rows)?;write(&tmp.join("tree.json"),&json!({"abstract_nodes":rows,"chance_cards":"query via turn:<card> or river:<card>"}))?;
 let (ws,commit,_)=memory()?;let mut summary=json!({"solution_id":id,"input_hash":input_hash,"schema_version":"1.0","engine_version":"0.1.0","engine_commit":ENGINE,"build_target":BUILD_TARGET,"cache_hit":false,"status":if exp<=target{"OK"}else{"TARGET_NOT_REACHED"},"stop_reason":stop,"target_reached":exp<=target,"iterations":done,"tree_nodes":game.benchmark_node_count(),"tree_build_time_ms":build,"allocation_time_ms":allocation,"solve_time_ms":solve_ms,"estimated_memory_bytes":estimate,"peak_working_set_bytes":ws,"peak_commit_bytes":commit,"compression":compression,"exploitability_chips":exp,"exploitability_bb":exp/100.,"exploitability_pct_pot":100.*exp/config.starting_pot as f32,"convergence_history":history,"ev_baseline":"decision_point_fold_zero"});
 for (key,value) in final_progress.as_object().ok_or("progress object missing")? {
  summary[key]=value.clone();
 }
 summary["partial"]=json!(partial);
 if let Some(provenance)=input.get(range_manager::PROVENANCE_FIELD) {
  summary["prepared_range_id"]=provenance["prepared_range_id"].clone();
 }
 fs::OpenOptions::new().write(true).open(tmp.join("solution.bin")).and_then(|file|file.sync_all()).map_err(err)?;
 write(&tmp.join("summary.json"),&summary)?;let mut checks=json!({});for name in ["input.json","summary.json","solution.bin","tree.json"]{checks[name]=json!(filehash(&tmp.join(name))?)}
 write(&tmp.join("meta.json"),&json!({"solution_id":id,"schema_version":"1.0","engine_commit":ENGINE,"checksums":checks,"created_unix_s":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(err)?.as_secs()}))?;
 if total_size(&cache)?>QUOTA{return Err(fail("CACHE_QUOTA_EXCEEDED"))}fs::rename(&tmp,&dest).map_err(err)?;Ok(summary)
 })();if result.is_err(){let _=fs::remove_dir_all(&tmp);}result
}
fn token(a:&Action)->String{format!("{a:?}")}
fn query(v:&Value,budget:u64)->R<Value>{
 let id=text(&v["solution_id"])?;valid_id(id)?;let p=root()?.join(id);
 let (summary, input, provenance) = read_solution(&p, id)?;
 let (mut g,memo):(PostFlopGame,String)=load_data_from_file(p.join("solution.bin"),Some(budget.saturating_sub(32*MIB)))?;if memo!=id{return Err(fail("CACHE_CORRUPTED: memo"))}
 if let Some(nodes)=v["nodes"].as_array() {
  if nodes.is_empty() || nodes.len()>8 || v.get("node_path").is_some() {
   return Err(fail("INVALID_INPUT: use 1–8 nodes or a single node_path"));
  }
  let mut results=Vec::with_capacity(nodes.len());
  for node in nodes {
   if node["combo"].as_str().is_some_and(|s|s.split(',').count()>32) {
    return Err(fail("INVALID_INPUT: maximum 32 combo selectors per node"));
   }
   g.back_to_root();
   results.push(query_node(&mut g,node,id,&summary,&input,32)?);
  }
  return Ok(json!({"solution_id":id,"range_provenance":provenance,"nodes":results}));
 }
 let mut result = query_node(&mut g,v,id,&summary,&input,200)?;
 result["range_provenance"] = provenance;
 Ok(result)
}
fn query_node(g:&mut PostFlopGame,v:&Value,id:&str,summary:&Value,input:&Value,max_rows:u64)->R<Value>{
 let path=v["node_path"].as_array().ok_or("INVALID_INPUT: node_path")?;if path.len()>128{return Err(fail("INVALID_INPUT: path length"))}
 for item in path{let t=text(item)?;if g.is_terminal_node(){return Err(fail("INVALID_INPUT: terminal path"))}if g.is_chance_node(){let prefix=if g.current_board().len()==3{"turn:"}else{"river:"};let c=card_from_str(t.strip_prefix(prefix).ok_or_else(||format!("INVALID_INPUT: {prefix}<card> expected"))?)?;if c>=52||g.possible_cards()&(1u64<<c)==0{return Err(fail("INVALID_INPUT: impossible chance card"))}g.play(c as usize);}else{let a=g.available_actions();let i=a.iter().position(|x|token(x)==t).ok_or("INVALID_INPUT: unavailable action")?;g.play(i);}}
 let board=g.current_board().into_iter().map(card_to_string).collect::<R<Vec<_>>>()?;let b=g.total_bet_amount();let pot=input["starting_pot_bb"].as_f64().ok_or("CACHE_CORRUPTED")?+(b[0]+b[1]) as f64/100.;
 let mut result=json!({"solution_id":id,"schema_version":"1.0","status":summary["status"],"target_reached":summary["target_reached"],"node_path":path,"current_board":board,"pot_bb":pot,"ev_baseline":"decision_point_fold_zero","node_type":if g.is_terminal_node(){"terminal"}else if g.is_chance_node(){"chance"}else{"decision"}});
 let remaining=input["effective_stack_bb"].as_f64().ok_or("CACHE_CORRUPTED")?-(b[0].max(b[1]) as f64/100.);
 result["effective_stack_bb"]=json!(remaining);
 result["spr"]=json!(remaining/pot);
 result["street"]=json!(match board.len(){3=>"flop",4=>"turn",_=>"river"});
 result["partial"]=json!(summary["target_reached"]==false);
 result["convergence"]=json!({"exploitability_chips":summary["exploitability_chips"],"target_reached":summary["target_reached"]});
 if g.is_terminal_node(){return Ok(result)}if g.is_chance_node(){result["possible_cards"]=json!((0..52u8).filter(|c|g.possible_cards()&(1u64<<*c)!=0).map(card_to_string).collect::<R<Vec<_>>>()?);return Ok(result)}
 let player=g.current_player();g.cache_normalized_weights();let actions=g.available_actions();let n=g.private_cards(player).len();let names=holes_to_strings(g.private_cards(player))?;let w=g.weights(player);let nw=g.normalized_weights(player);let strategy=g.strategy();let ev=g.expected_values_detail(player);let equity=g.equity(player);let evs=g.expected_values(player);
 let sum:f32=nw.iter().sum();let mut aggregate=Vec::new();for j in 0..actions.len(){let f:f32=(0..n).map(|i|if nw[i]>0.{nw[i]*strategy[j*n+i]}else{0.}).sum();aggregate.push(if sum>0.{Some(f/sum)}else{None})}
 let range_ev:f32=(0..n).map(|i|if nw[i]>0.{nw[i]*evs[i]/100.}else{0.}).sum();
 let filter=v["combo"].as_str();let wanted=if let Some(s)=filter{Some(weighted(s)?)}else{None};let offset=v["offset"].as_u64().unwrap_or(0) as usize;let limit=v["limit"].as_u64().unwrap_or(100).clamp(1,max_rows) as usize;
 let mut rows=Vec::new();let mut matched=0;for i in 0..n{let (a,b)=g.private_cards(player)[i];if wanted.as_ref().is_some_and(|r|r.get_weight_by_cards(a,b)<=0.){continue}matched+=1;
 if (wanted.is_none() && v.get("limit").is_none()) || matched<=offset || rows.len()>=limit {continue}
 let defined=nw[i]>0.;rows.push(json!({"combo":names[i],"weight":w[i],"normalized_weight":nw[i],"action_frequencies":(0..actions.len()).map(|j|if defined{Some(strategy[j*n+i])}else{None}).collect::<Vec<_>>(),"action_ev_bb":(0..actions.len()).map(|j|if defined{Some(ev[j*n+i]/100.)}else{None}).collect::<Vec<_>>(),"ev_loss_bb":(0..actions.len()).map(|j|if defined{Some(((0..actions.len()).map(|k|ev[k*n+i]).fold(f32::NEG_INFINITY,f32::max)-ev[j*n+i])/100.)}else{None}).collect::<Vec<_>>(),"equity":if defined{Some(equity[i])}else{None},"ev_bb":if defined{Some(evs[i]/100.)}else{None}}))}
 result["current_player"]=json!(if player==0{"oop"}else{"ip"});result["available_actions"]=json!(actions.iter().map(token).collect::<Vec<_>>());result["range_action_frequencies"]=json!(aggregate);result["range_ev_bb"]=json!(if sum>0.{Some(range_ev/sum)}else{None});result["weighted_combo_count"]=json!(w.iter().sum::<f32>());
 result["total_combos"]=json!(matched);
 result["combos"]=json!(rows);Ok(result)
}
fn manage(v:&Value)->R<Value>{let p=root()?;match text(&v["action"])?{"list"=>{let mut rows=Vec::new();for e in fs::read_dir(&p).map_err(err)?{let e=e.map_err(err)?;let id=e.file_name().to_string_lossy().to_string();if valid_id(&id).is_ok(){rows.push(json!({"solution_id":id,"summary":read(&e.path().join("summary.json")).ok()}))}}Ok(json!({"solutions":rows,"storage_bytes":total_size(&p)?,"quota_bytes":QUOTA}))},"inspect"=>{let id=text(&v["solution_id"])?;valid_id(id)?;inspect_solution(&p.join(id),id)},"delete"=>{let id=text(&v["solution_id"])?;valid_id(id)?;if v["confirm"]!=true{return Err(fail("INVALID_INPUT: confirm deletion"))}fs::remove_dir_all(p.join(id)).map_err(err)?;Ok(json!({"status":"DELETED","solution_id":id}))},"export"=>{let id=text(&v["solution_id"])?;valid_id(id)?;let from=p.join(id);verify(&from,id)?;let to=PathBuf::from(text(&v["destination"])?);fs::create_dir(&to).map_err(err)?;for n in ["meta.json","input.json","summary.json","solution.bin","tree.json"]{fs::copy(from.join(n),to.join(n)).map_err(err)?;}Ok(json!({"status":"EXPORTED","destination":to}))},_=>Err(fail("INVALID_INPUT: unsupported manage action"))}}
fn worker(v:&Value,budget:u64)->R<Value>{rayon::ThreadPoolBuilder::new().num_threads(4).build_global().map_err(err)?;match text(&v["operation"])?{"solve_spot"=>solve(&v["input"],budget,text(&v["worker_job_id"])? ),"query_solution"=>query(&v["input"],budget),"manage_solutions"=>manage(&v["input"]),_=>Err(fail("INVALID_INPUT: operation"))}}
fn output(r:R<Value>)->Value{match r{Ok(v)=>v,Err(e)=>json!({"status":"ERROR","error":e})}}
#[cfg(windows)]
struct Handle(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
impl Drop for Handle{fn drop(&mut self){unsafe{CloseHandle(self.0);}}}
#[cfg(windows)]
fn wide(s:&str)->Vec<u16>{s.encode_utf16().chain(Some(0)).collect()}
fn active_path()->R<PathBuf>{Ok(root()?.join(".active-job.json"))}
#[cfg(windows)]
fn control(v:&Value)->R<Value>{
 let active=active_path()?;let m=match read(&active){Ok(m)=>m,Err(_) =>return Ok(json!({"status":"IDLE"}))};
 if v["action"]=="stop" && m["operation"]!="solve_spot" {return Err(fail("INVALID_INPUT: stop requires a solve job"))}
 let name=wide(text(&m["event"])?);
 let event=Handle(unsafe{OpenEventW(EVENT_MODIFY_STATE|0x00100000,0,name.as_ptr())});
 if event.0.is_null(){return Ok(json!({"status":"IDLE"}))}
 if v["action"]=="status"{return Ok(json!({"status":"RUNNING","job_id":m["job_id"],"operation":m["operation"],"worker_pid":m["worker_pid"],"cancel_requested":unsafe{WaitForSingleObject(event.0,0)}==0,"progress":read(&progress_file(text(&m["job_id"])?,"progress")?).ok()}))}
 if v["action"]=="stop" && v["job_id"]==m["job_id"] && m["operation"]=="solve_spot" {
  fs::File::create(progress_file(text(&m["job_id"])?,"stop")?).map_err(err)?;
  return Ok(json!({"status":"STOPPING","job_id":m["job_id"]}));
 }
 if v["job_id"]!=m["job_id"]{return Err(fail("INVALID_INPUT: matching job_id required"))}
 if unsafe{SetEvent(event.0)}==0{return Err(fail("CANCEL_FAILED"))}
 Ok(json!({"status":"CANCEL_REQUESTED","job_id":m["job_id"]}))
}
struct Active(PathBuf);impl Drop for Active{fn drop(&mut self){let _=fs::remove_file(&self.0);}}
fn supervise(v:&Value)->R<Value>{supervise_cancel(v,None,None)}
#[cfg(windows)]
fn supervise_cancel(v:&Value,cancel:Option<&AtomicBool>,mcp_job:Option<&McpJobState>)->R<Value>{
 if cancel.is_some_and(|c|c.load(Ordering::Acquire)){return Err(fail("CANCELLED"))}
 if v["operation"]=="manage_solutions" && (v["input"]["action"]=="status"||v["input"]["action"]=="cancel"||v["input"]["action"]=="stop"){return control(&v["input"])}

 let mutex_name:Vec<u16>="Local\\PersonalSolver-v1-cache".encode_utf16().chain(Some(0)).collect();let mutex=Handle(unsafe{CreateMutexW(std::ptr::null(),0,mutex_name.as_ptr())});if mutex.0.is_null(){return Err(fail("SAFETY_GUARD_UNAVAILABLE: mutex"))}let wait=unsafe{WaitForSingleObject(mutex.0,0)};if wait!=0&&wait!=128{return Err(fail("BUSY: active job"))}
 struct Lock(Handle);impl Drop for Lock{fn drop(&mut self){unsafe{ReleaseMutex(self.0.0);}}}let _lock=Lock(mutex);
 let avail=available()?;
 let budget=(2560*MIB).min(avail*60/100);
 if budget<64*MIB {
  return Err(format!("MEMORY_PRESSURE: available_bytes={avail}; effective_budget_bytes={budget}; estimated_additional_bytes=unknown; buffer_bytes={RAM_BUFFER}; try 16-bit compression or a smaller tree"));
 }
 let job=Handle(unsafe{CreateJobObjectW(std::ptr::null(),std::ptr::null())});if job.0.is_null(){return Err(fail("SAFETY_GUARD_UNAVAILABLE: create job"))}
 let mut limits:JOBOBJECT_EXTENDED_LIMIT_INFORMATION=unsafe{std::mem::zeroed()};limits.BasicLimitInformation.LimitFlags=JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE|JOB_OBJECT_LIMIT_PROCESS_MEMORY;limits.ProcessMemoryLimit=budget as usize;
 if unsafe{SetInformationJobObject(job.0,JobObjectExtendedLimitInformation,&limits as *const _ as *const _,std::mem::size_of_val(&limits) as u32)}==0{return Err(fail("SAFETY_GUARD_UNAVAILABLE: job limits"))}
 let p=root()?;let report=p.join(format!(".worker-{}.json",std::process::id()));let out=fs::File::create(&report).map_err(err)?;
 let mut child=Command::new(std::env::current_exe().map_err(err)?).arg("--worker").arg(budget.to_string()).stdin(Stdio::piped()).stdout(Stdio::from(out)).stderr(Stdio::inherit()).spawn().map_err(err)?;
 if unsafe{AssignProcessToJobObject(job.0,child.as_raw_handle() as _)}==0{let _=child.kill();let _=child.wait();let _=fs::remove_file(&report);return Err(fail("SAFETY_GUARD_UNAVAILABLE: assignment (nested job may restrict)"))}
 let pid=child.id();let result=(||->R<Value>{
 let mut job_id=format!("{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(err)?.as_nanos());
 if let Some(job)=mcp_job {job_id=job.id.clone();}
 let progress_path=progress_file(&job_id,"progress")?;
 let stop_path=progress_file(&job_id,"stop")?;
 let _progress=Active(progress_path.clone());
 let _progress_tmp=Active(progress_path.with_extension("progress-tmp"));
 let _stop=Active(stop_path.clone());
 let name=format!("Local\\PersonalSolver-cancel-{job_id}");let event=Handle(unsafe{CreateEventW(std::ptr::null(),1,0,wide(&name).as_ptr())});if event.0.is_null(){return Err(fail("SAFETY_GUARD_UNAVAILABLE: cancel event"))}
 let active=active_path()?;let _active=Active(active.clone());let tmp=active.with_extension("tmp");write(&tmp,&json!({"job_id":job_id,"event":name,"operation":v["operation"],"worker_pid":pid}))?;if active.exists(){fs::remove_file(&active).map_err(err)?;}fs::rename(&tmp,&active).map_err(err)?;
let mut stdin=child.stdin.take().ok_or("worker stdin")?;let mut request=v.clone();request["worker_job_id"]=json!(job_id);serde_json::to_writer(&mut stdin,&request).map_err(err)?;drop(stdin);
 let default_limit=if v["operation"]=="solve_spot"{v["input"]["settings"]["time_limit_s"].as_f64().unwrap_or(300.).clamp(0.001,3600.)+60.}else{120.};
 let limit=std::env::var("PERSONAL_SOLVER_WATCHDOG_CAP_S").ok()
  .and_then(|value|value.parse::<f64>().ok()).filter(|seconds|seconds.is_finite() && *seconds>=0.001)
  .map_or(default_limit,|seconds|seconds.min(default_limit));
 let t=Instant::now();
 loop{
 if let Some(job)=mcp_job {
  job.started.store(true,Ordering::Release);
  if job.stop.load(Ordering::Acquire) && !stop_path.exists() {fs::File::create(&stop_path).map_err(err)?;}
  if let Ok(value)=read(&progress_path) {*job.progress.lock().map_err(err)?=Some(value);}
 }
 if let Some(status)=child.try_wait().map_err(err)?{if !status.success(){return Err(fail("WORKER_CRASH: nonzero exit (possible memory limit)"))}return read(&report)}if cancel.is_some_and(|c|c.load(Ordering::Acquire))||unsafe{WaitForSingleObject(event.0,0)}==0{return Err(fail("CANCELLED"))}if t.elapsed()>Duration::from_secs_f64(limit){return Err(fail("TIME_LIMIT_REACHED: hard watchdog"))}if available()?<64*MIB{return Err(fail("MEMORY_PRESSURE"))}std::thread::sleep(Duration::from_millis(50));}
 })();if result.is_err(){let _=child.kill();let _=child.wait();}let _=fs::remove_file(report);let _=fs::remove_dir_all(p.join(format!(".pending-{pid}")));result
}
fn cli(path: &Path) -> R<Value> {
 let mut request=read(path)?;
 if request["operation"]=="solve_spot" {
  request["input"]=match range_manager::solve_input(&request["input"]) {
   Ok(input)=>input,
   Err(error)=>return Ok(error.into_value()),
  };
 }
 supervise(&request)
}
fn main(){let args:Vec<String>=std::env::args().collect();if args.get(1).map(String::as_str)==Some("--mcp"){if let Err(e)=mcp(){eprintln!("MCP transport: {e}");std::process::exit(1)}return;}let result=match args.get(1).map(String::as_str){Some("--worker")=>{let mut s=String::new();match io::stdin().take(16*MIB).read_to_string(&mut s){Ok(_)=>serde_json::from_str::<Value>(&s).map_err(err).and_then(|v|worker(&v,args.get(2).and_then(|s|s.parse().ok()).unwrap_or(0))),Err(e)=>Err(err(e))}},Some("--cli")=>args.get(2).ok_or_else(||fail("INVALID_INPUT: request path")).and_then(|p|cli(Path::new(p))),_=>Err(fail("usage: personal-solver --cli request.json"))};let v=output(result);println!("{}",serde_json::to_string_pretty(&v).unwrap());if v["status"]=="ERROR"&&args.get(1).map(String::as_str)!=Some("--worker"){std::process::exit(1)}}

const MCP_VERSION:&str="0.3.0";
struct McpJob {
 state:Arc<McpJobState>,
 thread:std::thread::JoinHandle<()>,
}
struct McpJobState {
 id:String,
 solve:bool,
 cancel:AtomicBool,
 stop:AtomicBool,
 started:AtomicBool,
 progress:Mutex<Option<Value>>,
 result:Mutex<Option<Value>>,
}
impl McpJobState {
 fn snapshot(&self)->R<Value>{
  let result=self.result.lock().map_err(err)?;
  let (status,state)=match &*result {
   Some(v) if v["error"]=="CANCELLED"=>("CANCELLED","cancelled"),
   Some(v) if v["status"]=="ERROR"=>("ERROR","failed"),
   Some(v) if self.solve && v["partial"]==true=>("COMPLETED","partial"),
   Some(_)=>("COMPLETED","completed"),
   None if self.cancel.load(Ordering::Acquire)=>("CANCEL_REQUESTED","stopping"),
   None if self.stop.load(Ordering::Acquire)=>("RUNNING","stopping"),
   None if self.started.load(Ordering::Acquire)=>("RUNNING","running"),
   None=>("RUNNING","queued"),
  };
  let mut snapshot=json!({"job_id":self.id,"status":status,"job_state":state,
   "progress":*self.progress.lock().map_err(err)?});
  if let Some(value)=&*result {
   snapshot["result"]=value.clone();
   if value.get("stop_reason").is_some(){snapshot["stop_reason"]=value["stop_reason"].clone();}
  }
  Ok(snapshot)
 }
 fn running(&self)->bool{self.result.lock().map(|x|x.is_none()).unwrap_or(false)}
}
fn tool_defs()->Value{
 let sizes=json!({"type":"object","required":["bet","raise"],"properties":{"bet":{"type":"array","items":{"type":"string"},"maxItems":8},"raise":{"type":"array","items":{"type":"string"},"maxItems":8}},"additionalProperties":false});
 let street=json!({"type":"object","required":["oop","ip"],"properties":{"oop":sizes,"ip":sizes,"donk":{"type":["array","null"],"items":{"type":"string"}}}});
 let mut tools=json!([
 {"name":"solve_spot","description":"Offline study only. Solve a heads-up NLHE flop/turn/river spot using a local prepared_range_id or manual weighted ranges, BB and bet tree. Starts an asynchronous local job. Poll manage_solutions job_status with job_id; never invent strategy. Cache reused if exact input matches.","inputSchema":{"type":"object","required":["schema_version","street","board","starting_pot_bb","effective_stack_bb","rake","tree","settings"],"oneOf":[{"required":["ranges","range_source"],"not":{"required":["prepared_range_id"]}},{"required":["prepared_range_id"],"not":{"anyOf":[{"required":["ranges"]},{"required":["range_source"]}]}}],"properties":{"schema_version":{"const":"1.0","type":"string"},"street":{"enum":["flop","turn","river"],"type":"string"},"board":{"type":"array","minItems":3,"maxItems":5,"uniqueItems":true,"items":{"type":"string","pattern":"^[2-9TJQKA][cdhs]$"}},"starting_pot_bb":{"type":"number","exclusiveMinimum":0},"effective_stack_bb":{"type":"number","exclusiveMinimum":0},"prepared_range_id":{"type":"string","pattern":"^[0-9a-f]{64}$"},"ranges":{"type":"object","required":["oop","ip"],"properties":{"oop":{"type":"string"},"ip":{"type":"string"}}},"range_source":{"type":"string","enum":["benchmark","reference_solver","assumed","manual"]},"rake":{"type":"object","required":["rate","cap_bb"],"properties":{"rate":{"type":"number","minimum":0,"maximum":1},"cap_bb":{"type":"number","minimum":0}}},"tree":{"type":"object","required":["river","add_allin_threshold","force_allin_threshold","merging_threshold"],"properties":{"flop":street,"turn":street,"river":street,"add_allin_threshold":{"type":"number","minimum":0},"force_allin_threshold":{"type":"number","minimum":0},"merging_threshold":{"type":"number","minimum":0}}},"settings":{"type":"object","required":["compression","target_pct_pot","max_iterations","time_limit_s"],"properties":{"compression":{"anyOf":[{"type":"boolean"},{"const":"auto"}]},"target_pct_pot":{"type":"number","exclusiveMinimum":0},"max_iterations":{"type":"integer","minimum":1,"maximum":100000},"time_limit_s":{"type":"number","minimum":0.001,"maximum":3600}}}}}},
 {"name":"query_solution","description":"Read an existing native solution without solving again. Root node_path=[]; follow exact available_actions; turn check-check river example [\"Check\",\"Check\",\"river:Ah\"]. Action sizes are engine chips (100=1bb); EV BB fold-zero; frequencies and equity 0..1. Batch via nodes or single node_path. Optional combo filter (e.g. AQs or AhQh), pagination.","inputSchema":{"type":"object","required":["solution_id"],"oneOf":[{"required":["node_path"]},{"required":["nodes"]}],"properties":{"nodes":{"type":"array","minItems":1,"maxItems":8,"items":{"type":"object","required":["node_path"],"properties":{"node_path":{"type":"array","items":{"type":"string"},"maxItems":128},"combo":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":32}}}},"solution_id":{"type":"string","pattern":"^[0-9a-f]{64}$"},"node_path":{"type":"array","items":{"type":"string"},"maxItems":128},"combo":{"type":"string"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200}}}},
 {"name":"manage_solutions","description":"List/inspect cached solutions; job_status polls asynchronous solve/query and job_stop finalizes a solve and job_cancel discards active work by job_id. status/cancel refer to shared CLI worker. Export to a new directory or delete only with explicit user authorization and confirm=true.","inputSchema":{"type":"object","required":["action"],"properties":{"action":{"type":"string","enum":["list","inspect","export","delete","status","cancel","stop","job_status","job_cancel","job_stop"]},"solution_id":{"type":"string"},"destination":{"type":"string"},"confirm":{"type":"boolean"},"job_id":{"type":"string"}}}}
 ]);
 #[cfg(target_os = "linux")]
 if std::env::var("PERSONAL_SOLVER_PROFILE").as_deref() == Ok("heavy") {
  let target = if cfg!(target_feature = "avx2") {"AVX2 build"} else {"non-AVX2 build; rebuild with the heavy Linux build profile"};
  let existing = tools[0]["description"].as_str().expect("solve description");
  tools[0]["description"] = json!(format!(
   "Bak-Daeng High-RAM Cloud Solver (30 GB RAM target, {target}). Supports multi-sizing flop, turn and river trees (e.g. 2-4 bet/raise sizes), overbets, and turn/river donk sizes where applicable. RAM Guard still applies; large trees can be refused. Suggested Natural8 Rush & Cash NL2 rake: rate 0.05, cap_bb 3.0 (rake only; exclude jackpot/other fees). Set rake explicitly for the hand. {existing}"
  ));
 }
 tools.as_array_mut().expect("MCP tools array").extend(
  range_manager::tool_definitions().as_array().expect("range tools array").iter().cloned()
 );
 tools.as_array_mut().expect("MCP tools array").push(hand_history::tool());
 tools
}
fn launch_job(jobs:&mut Vec<McpJob>,operation:&str,args:&Value)->R<Value>{
 if jobs.iter().any(|j|j.state.running()){return Err(fail("BUSY: active MCP job; poll manage_solutions"))}
 while jobs.len()>=8{jobs.remove(0);}
 let id=format!("mcp-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(err)?.as_nanos());
 let state=Arc::new(McpJobState{
  id:id.clone(),solve:operation=="solve_spot",
  cancel:Default::default(),stop:Default::default(),started:Default::default(),
  progress:Default::default(),result:Default::default(),
 });
 let worker=state.clone();
 let req=json!({"operation":operation,"input":args});
 let thread=std::thread::spawn(move||{
  let v=std::panic::catch_unwind(||output(supervise_cancel(&req,Some(&worker.cancel),Some(&worker))))
    .unwrap_or_else(|_|json!({"status":"ERROR","error":"WORKER_CRASH: supervisor panic"}));
  if let Ok(mut slot)=worker.result.lock(){*slot=Some(v);}
 });
 jobs.push(McpJob{state,thread});
 Ok(json!({"job_id":id,"status":"RUNNING","job_state":"queued","poll":"manage_solutions(action=job_status, job_id)"}))

}
fn mcp_call(jobs:&mut Vec<McpJob>,name:&str,args:&Value)->R<Value>{
 if !args.is_object(){return Err(fail("INVALID_INPUT: arguments must be object"))}
 match name{
 "parse_hand_history"=>Ok(hand_history::call(args)),
 "list_ranges"=>Ok(range_manager::list(args).unwrap_or_else(range_manager::RangeError::into_value)),
 "prepare_spot"=>Ok(range_manager::prepare(args).unwrap_or_else(range_manager::RangeError::into_value)),
 "solve_spot"=>{
  let input=match range_manager::solve_input(args) {
   Ok(input)=>input,
   Err(error)=>return Ok(error.into_value()),
  };
  resolve(&input)?;
  launch_job(jobs,name,&input)
 },
 "query_solution"=>{valid_id(text(&args["solution_id"])?)?;if !args["node_path"].is_array()&&!args["nodes"].is_array(){return Err(fail("INVALID_INPUT: node_path"))} // async loading avoids protocol timeout on large binary
 launch_job(jobs,name,args)},
 "manage_solutions"=>{let a=text(&args["action"])?;match a{
 "job_status"|"job_cancel"|"job_stop"=>{let id=text(&args["job_id"])?;let j=jobs.iter().map(|job|job.state.as_ref()).find(|j|j.id==id).ok_or("JOB_NOT_FOUND")?;if a=="job_cancel"&&j.running(){j.cancel.store(true,Ordering::Release);}
 if a=="job_stop" && j.running() {
  if !j.solve{return Err(fail("INVALID_INPUT: stop requires a solve job"))}
  j.stop.store(true,Ordering::Release);
 }
 j.snapshot()},
 "status"|"cancel"|"stop"=>supervise(&json!({"operation":name,"input":args})),
 "list"|"inspect"|"export"|"delete"=>{if (a=="export"||a=="delete")&&args["confirm"]!=true{return Err(fail("INVALID_INPUT: explicit confirm=true required"))}supervise(&json!({"operation":name,"input":args}))},
 _=>Err(fail("INVALID_INPUT: manage action"))}},
 _=>Err(fail("UNKNOWN_TOOL"))
 }
}
fn rpc_error(id:Value,code:i32,message:&str)->Value{json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})}
fn rpc_result(id:Value,r:Value)->Value{json!({"jsonrpc":"2.0","id":id,"result":r})}
fn rpc_write(w:&mut impl Write,v:&Value)->R<()>{serde_json::to_writer(&mut *w,v).map_err(err)?;w.write_all(b"\n").map_err(err)?;w.flush().map_err(err)}
fn mcp()->R<()>{
 let mut jobs:Vec<McpJob>=Vec::new();let stdin=io::stdin();let mut input=stdin.lock();let stdout=io::stdout();let mut out=stdout.lock();let mut initialized=false;let mut line=Vec::new();
 let transport=(||->R<()>{loop{
 line.clear();let n=(&mut input).take(1024*1024+1).read_until(b'\n',&mut line).map_err(err)?;if n==0{break}if n>1024*1024{return Err(fail("request line too large"))}
 let v:Value=match serde_json::from_slice(&line){Ok(v)=>v,Err(_)=>{rpc_write(&mut out,&rpc_error(Value::Null,-32700,"Parse error"))?;continue}};
 if !v.is_object()||v["jsonrpc"]!="2.0"||!v["method"].is_string(){rpc_write(&mut out,&rpc_error(v["id"].clone(),-32600,"Invalid Request"))?;continue}
 let method=v["method"].as_str().unwrap();let id=v["id"].clone();let params=&v["params"];if v.get("id").is_none(){if method=="notifications/initialized"{initialized=true;}continue}
 let response=match method{
 "initialize"=>{let requested=params["protocolVersion"].as_str().unwrap_or("");let version=if ["2024-11-05","2025-03-26","2025-06-18","2025-11-25"].contains(&requested){requested}else{"2025-11-25"};rpc_result(id,json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"personal-solver","version":MCP_VERSION},"instructions":"Local offline poker study only. solve_spot and query_solution return job_id; poll manage_solutions job_status until completed. Use list_ranges and prepare_spot for local charts. Never fabricate output; no real-time play assistance."}))},
 "ping"=>rpc_result(id,json!({})),
 _ if !initialized=>rpc_error(id,-32002,"Server not initialized"),
 "tools/list"=>rpc_result(id,json!({"tools":tool_defs()})),
 "tools/call"=>{let name=params["name"].as_str().unwrap_or("");if !["solve_spot","query_solution","manage_solutions","list_ranges","prepare_spot","parse_hand_history"].contains(&name){rpc_error(id,-32602,"Unknown tool")}else{let empty=json!({});let a=params.get("arguments").unwrap_or(&empty);let result=output(mcp_call(&mut jobs,name,a));let is_error=result["status"]=="ERROR"||result["status"]=="CANCELLED";rpc_result(id,json!({"content":[{"type":"text","text":serde_json::to_string(&result).map_err(err)?}],"isError":is_error}))}},
 _=>rpc_error(id,-32601,"Method not found")};
 rpc_write(&mut out,&response)?;
 }Ok(())})();
 for j in &jobs{j.state.cancel.store(true,Ordering::Release);}
 for j in jobs{let _=j.thread.join();}
 transport
}
