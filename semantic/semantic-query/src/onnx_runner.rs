//! One ONNX query session: the runtime the host supplies, the session options both C# embedders used
//! (all graph optimizations, intra-op threads half the cores up to 4, one inter-op thread), inputs by name.

use std::path::Path;
use std::sync::{Mutex, OnceLock};

use ort::session::builder::GraphOptimizationLevel;
use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

use crate::{err, Error, Result};

static RUNTIME: OnceLock<std::result::Result<Environment, String>> = OnceLock::new();

/// Loads the ONNX Runtime shared library at `path` (the app's `onnxruntime.dll`) once per process. Later calls
/// return the first call's outcome; the path of a later call is not used.
pub fn init_runtime(path: &Path) -> Result<()> {
    RUNTIME
        .get_or_init(|| {
            let builder = ort::init_from(path).map_err(|e| format!("ONNX Runtime {}: {e}", path.display()))?;
            builder.with_name("seforim-semantic").build().map_err(|e| format!("ONNX Runtime {}: {e}", path.display()))
        })
        .as_ref()
        .map(|_| ())
        .map_err(|e| Error(e.clone()))
}

pub struct OnnxRunner {
    session: Mutex<Session>,
    inputs: Vec<String>,
    output: String,
}

impl OnnxRunner {
    /// Opens `graph`; `output` names the output to read (None = the first one). `otzaria`: as Otzaria's
    /// `onnx_backend.rs` sessions, on x86-64 `session.x64quantprecision` = 1, so an int8 graph's
    /// products are exact (the AVX2 / AVX-512 kernels without VNNI otherwise clamp them in 16 bits and move
    /// every vector, to cosine 0.98; on VNNI CPUs the products are exact either way and the vectors the same;
    /// no effect on fp32 graphs or other CPUs; Pardes's own models keep the runtime's default, as Pardes runs them).
    /// `disable_kleidiai` (Otzaria: text recipe version 3) turns
    /// ARM's KleidiAI per-token int8 kernels off (`mlas.disable_kleidiai`).
    pub fn open(graph: &Path, output: Option<&str>, otzaria: bool, disable_kleidiai: bool) -> Result<Self> {
        let env = match RUNTIME.get() {
            Some(Ok(env)) => env,
            Some(Err(e)) => return Err(Error(e.clone())),
            None => return Err(Error("ONNX Runtime is not loaded (init_runtime)".into())),
        };
        if !graph.is_file() {
            return Err(Error(format!("model file missing: {}", graph.display())));
        }
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        let mut builder = Session::builder(env).map_err(err("session"))?;
        if otzaria && cfg!(target_arch = "x86_64") {
            builder = builder.with_config_entry("session.x64quantprecision", "1").map_err(err("session options"))?;
        }
        if disable_kleidiai {
            builder = builder.with_config_entry("mlas.disable_kleidiai", "1").map_err(err("session options"))?;
        }
        let session = builder
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(err("session options"))?
            .with_intra_threads((threads / 2).clamp(1, 4))
            .map_err(err("session options"))?
            .with_inter_threads(1)
            .map_err(err("session options"))?
            .commit_from_file(graph)
            .map_err(err(&graph.display().to_string()))?;
        let inputs = session.inputs().iter().map(|i| i.name().to_string()).collect();
        let output = match output {
            Some(o) => o.to_string(),
            None => session.outputs().first().map(|o| o.name().to_string()).ok_or_else(|| Error("the model has no output".into()))?,
        };
        Ok(Self { session: Mutex::new(session), inputs, output })
    }

    /// Runs one query: `input_ids` = the ids, `attention_mask` = ones, any other input zeros (token types).
    pub fn run(&self, ids: &[i64]) -> Result<Vec<f32>> {
        let n = ids.len();
        let mut feeds: Vec<(String, Tensor<i64>)> = Vec::with_capacity(self.inputs.len());
        for name in &self.inputs {
            let data: Vec<i64> = match name.as_str() {
                "input_ids" => ids.to_vec(),
                "attention_mask" => vec![1; n],
                _ => vec![0; n],
            };
            feeds.push((name.clone(), Tensor::from_array(([1usize, n], data)).map_err(err("input"))?));
        }
        let mut session = self.session.lock().unwrap_or_else(|p| p.into_inner());
        let outputs = session.run(feeds).map_err(err("model run"))?;
        let value = outputs.get(self.output.as_str()).ok_or_else(|| Error(format!("no output {}", self.output)))?;
        let (_, data) = value.try_extract_tensor::<f32>().map_err(err("model output"))?;
        Ok(data.to_vec())
    }
}
