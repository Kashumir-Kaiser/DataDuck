#[cfg(any(windows, test))]
pub(crate) use pipeline::write_session;
mod facts;
pub(crate) use facts::validate_profile_names;
mod pipeline;
mod planner;
mod render;
pub(crate) use render::ModelSize;
mod storage;
pub(crate) use pipeline::{run, Command};

use crate::profile::{CalendarSpec, HistogramSpec, ImportType, Type};
use serde::{Deserialize, Serialize};

const MODEL_LIMIT: usize = 16_000;

#[derive(Debug)]
pub(crate) struct ModelLimit(pub(super) &'static str);

impl std::fmt::Display for ModelLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ModelLimit {}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Contract {
    pub version: u32,
    pub template_version: u32,
    pub tables: Vec<Table>,
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Table {
    pub id: String,
    pub name: String,
    pub fields: Vec<Field>,
    pub axes: Vec<Axis>,
    pub charts: Vec<Chart>,
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Field {
    pub name: String,
    pub key: String,
    pub kind: Type,
    pub import: ImportType,
    #[serde(default)]
    pub utc: bool,
}
impl Field {
    pub fn fact_kind(&self) -> Type {
        if self.kind == Type::Empty {
            Type::Text
        } else {
            self.kind
        }
    }
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Axis {
    pub field: usize,
    pub spec: AxisSpec,
}
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "type", content = "values", rename_all = "snake_case")]
pub enum AxisSpec {
    Categories(Vec<String>),
    Years,
    Discrete(Vec<String>),
    Histogram(HistogramSpec),
    Calendar(CalendarSpec),
}
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Aggregate {
    Average,
    Sum,
    Min,
    Max,
}
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Visual {
    Bars,
    Columns,
    Line,
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Chart {
    pub axis: usize, // field ordinal, not index in axes
    pub measure: Option<usize>,
    pub aggregate: Option<Aggregate>,
    pub visual: Visual,
    pub title: String,
    pub rule: String,
}
