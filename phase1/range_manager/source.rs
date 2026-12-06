use super::{error, hash, valid_class, RangeResult};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;

// Deserialize objects explicitly. Value's default deserializer accepts duplicate
// keys, even when a later conversion uses a strongly typed schema.
pub(super) struct UniqueJson(pub Value);

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct JsonVisitor;
        impl<'de> Visitor<'de> for JsonVisitor {
            type Value = UniqueJson;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("JSON with unique object keys")
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(UniqueJson(value.into()))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(UniqueJson(value.into()))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(UniqueJson(value.into()))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Ok(UniqueJson(value.into()))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(UniqueJson(value.into()))
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Null))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(UniqueJson(value)) = sequence.next_element()? {
                    values.push(value);
                }
                Ok(UniqueJson(Value::Array(values)))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
                let mut values = Map::new();
                while let Some((key, UniqueJson(value))) = entries.next_entry::<String, UniqueJson>()? {
                    if values.insert(key, value).is_some() {
                        return Err(de::Error::custom("duplicate object key"));
                    }
                }
                Ok(UniqueJson(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(JsonVisitor)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(super) enum Action {
    #[serde(rename = "j")]
    Jam,
    #[serde(rename = "r")]
    Raise,
    #[serde(rename = "c")]
    Call,
    #[serde(rename = "f")]
    Fold,
}

impl Action {
    fn index(self) -> usize {
        match self {
            Self::Jam => 0,
            Self::Raise => 1,
            Self::Call => 2,
            Self::Fold => 3,
        }
    }
}

type Frequencies = [f64; 4];
type Spot = BTreeMap<String, Frequencies>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    schema_version: String,
    range_sets: BTreeMap<String, Mapping>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    nominal_stack_bb: u32,
    file: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct SourceIdentity {
    pub range_set: String,
    pub nominal_stack_bb: u32,
    pub filename: String,
    pub version: String,
    pub sha256: String,
    pub semantic_sha256: String,
    pub spot_count: usize,
    pub hand_spot_records: usize,
}

pub(super) struct Chart {
    pub identity: SourceIdentity,
    pub spots: BTreeMap<String, Spot>,
}

impl Chart {
    pub fn frequency(&self, spot: &str, hand: &str, action: Action) -> f64 {
        self.spots[spot]
            .get(hand)
            .unwrap_or(&[0., 0., 0., 100.])[action.index()]
            / 100.
    }
}

pub(super) struct Installation {
    directory: PathBuf,
    mappings: BTreeMap<String, Mapping>,
}

fn nominal_depth(name: &str) -> Option<u32> {
    match name {
        "100bb" => Some(100),
        "200bb" => Some(200),
        _ => None,
    }
}

fn read_bounded(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    fs::File::open(path)?.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_SOURCE_BYTES {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "file is larger than 16 MiB"));
    }
    Ok(data)
}

fn local_file(dir: &Path, filename: &str, code: &'static str) -> RangeResult<PathBuf> {
    let path = dir
        .join(filename)
        .canonicalize()
        .map_err(|_| error(code, format!("Cannot open {filename} in the configured ranges directory")))?;
    if !path.starts_with(dir) || !path.is_file() {
        return Err(error(code, "Range file must resolve to a file inside the ranges directory"));
    }
    Ok(path)
}

impl Installation {
    pub fn discover() -> RangeResult<Self> {
        let directory = match std::env::var_os("PERSONAL_SOLVER_RANGES_DIR") {
            Some(path) if !path.is_empty() => PathBuf::from(path),
            Some(_) => return Err(error("RANGE_DIRECTORY_NOT_FOUND", "PERSONAL_SOLVER_RANGES_DIR is empty")),
            None => std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|parent| parent.join("ranges")))
                .ok_or_else(|| error("RANGE_DIRECTORY_NOT_FOUND", "Cannot locate the executable's ranges directory"))?,
        };
        let directory = directory
            .canonicalize()
            .ok()
            .filter(|path| path.is_dir())
            .ok_or_else(|| error("RANGE_DIRECTORY_NOT_FOUND", "Set PERSONAL_SOLVER_RANGES_DIR to an existing directory or install ranges next to the executable"))?;

        let invalid = |message| error("RANGE_CONFIG_INVALID", message);
        let filename = "range-config.json";
        let mappings = match fs::symlink_metadata(directory.join(filename)) {
            Ok(_) => {
                let file = local_file(&directory, filename, "RANGE_CONFIG_INVALID")?;
                let bytes = read_bounded(&file).map_err(|_| invalid("Cannot read range-config.json"))?;
                let UniqueJson(value) = serde_json::from_slice(&bytes)
                    .map_err(|_| invalid("Range configuration must be JSON with unique keys"))?;
                let config: Config =
                    serde_json::from_value(value).map_err(|_| invalid("Invalid range configuration fields"))?;
                if config.schema_version != "1.0" || config.range_sets.is_empty() {
                    return Err(invalid("Expected schema_version 1.0 and at least one range set"));
                }
                for (name, mapping) in &config.range_sets {
                    let file = &mapping.file;
                    if nominal_depth(name) != Some(mapping.nominal_stack_bb)
                        || !file.to_ascii_lowercase().ends_with(".json")
                        || file.eq_ignore_ascii_case(filename)
                        || file.contains(['/', '\\', ':'])
                        || !matches!(Path::new(file).components().next(), Some(std::path::Component::Normal(_)))
                    {
                        return Err(invalid("Use a 100bb or 200bb mapping with its nominal depth and a local JSON filename"));
                    }
                }
                config.range_sets
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => [
                ("100bb", 100, "n8_rc_100bb_v1.0.json"),
                ("200bb", 200, "n8_rc_200bb_v1.1.json"),
            ]
            .into_iter()
            .map(|(key, nominal_stack_bb, file)| (key.into(), Mapping { nominal_stack_bb, file: file.into() }))
            .collect(),
            Err(_) => return Err(invalid("Cannot inspect range-config.json")),
        };
        Ok(Self { directory, mappings })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.mappings.keys().map(String::as_str)
    }

    pub fn load(&self, name: &str) -> RangeResult<Chart> {
        let mapping = self.mappings.get(name).ok_or_else(|| {
            error("RANGE_SET_NOT_FOUND", "Select an installed range set explicitly").with("range_set", name)
        })?;
        let path = local_file(&self.directory, &mapping.file, "RANGE_SET_NOT_FOUND")
            .map_err(|err| err.with("range_set", name))?;
        let bytes = read_bounded(&path).map_err(|e| {
            let code = if e.kind() == std::io::ErrorKind::InvalidData {
                "RANGE_SCHEMA_INVALID"
            } else {
                "RANGE_SET_NOT_FOUND"
            };
            error(code, "Cannot read the configured range source").with("range_set", name)
        })?;
        let (version, spots) = parse_chart(&bytes).map_err(|err| err.with("range_set", name))?;
        let semantic = serde_json::to_vec(&(&version, mapping.nominal_stack_bb, &spots))
            .map_err(|_| error("RANGE_SCHEMA_INVALID", "Cannot encode chart semantics"))?;
        let identity = SourceIdentity {
            range_set: name.into(),
            nominal_stack_bb: mapping.nominal_stack_bb,
            filename: mapping.file.clone(),
            version,
            sha256: hash(&bytes),
            semantic_sha256: hash(&semantic),
            spot_count: spots.len(),
            hand_spot_records: spots.values().map(Spot::len).sum(),
        };
        Ok(Chart { identity, spots })
    }
}

fn parse_chart(bytes: &[u8]) -> RangeResult<(String, BTreeMap<String, Spot>)> {
    let invalid = |message| error("RANGE_SCHEMA_INVALID", message);
    let UniqueJson(value) = serde_json::from_slice(bytes)
        .map_err(|_| invalid("Range source must be valid JSON with unique keys"))?;
    let field = |key| {
        value[key].as_str().filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("Expected nonempty version, date and source strings"))
    };
    let version = field("version")?.to_owned();
    field("date")?;
    field("source")?;
    if !value["meta"].is_object() || !value["legend"].is_object()
        || value.get("codename").is_some_and(|item| !item.is_string())
    {
        return Err(invalid("Expected meta and legend objects and an optional codename string"));
    }
    let raw_spots = value["spots"].as_object().filter(|spots| !spots.is_empty())
        .ok_or_else(|| invalid("Expected a nonempty spots object"))?;
    let mut spots = BTreeMap::new();
    for (name, raw_spot) in raw_spots {
        if name.trim() != name || name.is_empty() || name.len() > 256 {
            return Err(invalid("Invalid spot name"));
        }
        let hands = raw_spot.as_object().filter(|spot| !spot.is_empty())
            .ok_or_else(|| invalid("Each spot must contain hand records"))?;
        let mut spot = Spot::new();
        for (hand, record) in hands {
            if !valid_class(hand) {
                return Err(invalid("Invalid hand class"));
            }
            let record = record.as_object().ok_or_else(|| invalid("Invalid action record"))?;
            let mut frequencies = [0.; 4];
            for (action, value) in record {
                let index = match action.as_str() {
                    "j" => 0,
                    "r" => 1,
                    "c" => 2,
                    "f" => 3,
                    _ => return Err(invalid("Unknown action key")),
                };
                let frequency = value.as_f64().filter(|n| (0. ..=100.).contains(n))
                    .ok_or_else(|| invalid("Action frequency must be a number from 0 to 100"))?;
                frequencies[index] = if frequency == 0. { 0. } else { frequency };
            }
            if (frequencies.iter().sum::<f64>() - 100.).abs() > 1e-10 {
                return Err(invalid("Action frequencies must sum to 100 percent"));
            }
            spot.insert(hand.clone(), frequencies);
        }
        spots.insert(name.clone(), spot);
    }
    Ok((version, spots))
}
