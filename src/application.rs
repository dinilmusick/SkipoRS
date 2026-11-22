//! Portable Skipo application composition over the actual Wave 3 service and UI crates.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

use floksrs::controls::{Action as UiAction, Widget};
use floksrs::semantic_bridge::Bridge;
use frnlrs::semantic::Data;
use kloksrs::registry::{RegistryError, ServiceDefinition, ServiceRegistry, ServiceState};
use krnlrs::{Functionality, Service as KrnlService};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Invalid(&'static str),
    Registry(RegistryError),
    MissingService(String),
    NotRunning,
    Disposed,
    MissingHost(String),
    Service {
        id: String,
        operation: &'static str,
        reason: String,
    },
    Workflow {
        step: String,
        reason: String,
    },
    Cancelled,
    Ui(String),
}
impl From<RegistryError> for Error {
    fn from(e: RegistryError) -> Self {
        Self::Registry(e)
    }
}

/// All host access is explicit. Default methods reject unsupported capabilities.
pub trait Host: Send {
    fn now_ms(&self) -> Result<u64, String> {
        Err("clock unavailable".into())
    }
    fn read_workspace(&self, _path: &str) -> Result<Vec<u8>, String> {
        Err("workspace unavailable".into())
    }
    fn write_workspace(&self, _path: &str, _bytes: &[u8]) -> Result<(), String> {
        Err("workspace unavailable".into())
    }
    fn request(&self, _endpoint: &str, _body: &[u8]) -> Result<Vec<u8>, String> {
        Err("transport unavailable".into())
    }
    fn config(&self, _key: &str) -> Result<String, String> {
        Err("configuration unavailable".into())
    }
}
pub trait NativeService: Send {
    fn start(&mut self) -> Result<(), String>;
    fn stop(&mut self) -> Result<(), String>;
    fn dispose(&mut self) -> Result<(), String>;
    fn invoke(&mut self, input: Data) -> Result<Data, String>;
}

/// Thin adapter; KrnlRS retains ownership of the actual execution and lifecycle.
pub struct KrnlBinding<F> {
    inner: KrnlService<F>,
}
impl<F> KrnlBinding<F> {
    pub fn new(function: F) -> Self {
        Self {
            inner: KrnlService::new(function),
        }
    }
}
impl<F> NativeService for KrnlBinding<F>
where
    F: Functionality<Data, Data, String> + Send,
{
    fn start(&mut self) -> Result<(), String> {
        self.inner.start().map_err(|e| format!("{e:?}"))
    }
    fn stop(&mut self) -> Result<(), String> {
        self.inner.stop().map_err(|e| format!("{e:?}"))
    }
    fn dispose(&mut self) -> Result<(), String> {
        self.inner.dispose().map_err(|e| format!("{e:?}"))
    }
    fn invoke(&mut self, input: Data) -> Result<Data, String> {
        self.inner.invoke(input).map_err(|e| format!("{e:?}"))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Created,
    Running,
    Stopped,
    Degraded,
    Disposed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Literal(Data),
    FromStep(String),
    FromField { step: String, field: String },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    pub service: String,
    pub dependencies: BTreeSet<String>,
    pub input: Input,
    /// Extra retries beyond the first invocation, allowed only if idempotent.
    pub retries: u8,
    pub idempotent: bool,
}
impl Step {
    pub fn new(id: impl Into<String>, service: impl Into<String>, input: Input) -> Self {
        Self {
            id: id.into(),
            service: service.into(),
            dependencies: BTreeSet::new(),
            input,
            retries: 0,
            idempotent: false,
        }
    }
    pub fn after(mut self, id: impl Into<String>) -> Self {
        self.dependencies.insert(id.into());
        self
    }
    pub fn retry_idempotent(mut self, retries: u8) -> Self {
        self.idempotent = true;
        self.retries = retries;
        self
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workflow {
    pub id: String,
    pub steps: Vec<Step>,
}

pub struct Application {
    pub name: String,
    pub version: String,
    registry: ServiceRegistry,
    services: BTreeMap<String, Box<dyn NativeService>>,
    started: Vec<String>,
    pending_start_cleanup: Option<String>,
    phase: Phase,
    required_host: BTreeSet<String>,
    available_host: BTreeSet<String>,
    host: Option<Box<dyn Host>>,
    pub ui: Bridge,
    bindings: BTreeMap<String, String>,
    pub command_results: BTreeMap<String, Result<Data, Error>>,
    completed: BTreeMap<String, (Workflow, BTreeMap<String, Data>)>,
}
impl Application {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Result<Self, Error> {
        let (name, version) = (name.into(), version.into());
        if name.trim().is_empty() || version.trim().is_empty() {
            return Err(Error::Invalid("application identity required"));
        }
        Ok(Self {
            name,
            version,
            registry: ServiceRegistry::new(),
            services: BTreeMap::new(),
            started: Vec::new(),
            pending_start_cleanup: None,
            phase: Phase::Created,
            required_host: BTreeSet::new(),
            available_host: BTreeSet::new(),
            host: None,
            ui: Bridge::new(),
            bindings: BTreeMap::new(),
            command_results: BTreeMap::new(),
            completed: BTreeMap::new(),
        })
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn require_host(&mut self, capability: impl Into<String>) -> Result<(), Error> {
        if self.phase != Phase::Created {
            return Err(Error::Invalid("requirements are frozen"));
        }
        let cap = capability.into();
        if cap.trim().is_empty() {
            return Err(Error::Invalid("empty capability"));
        }
        self.required_host.insert(cap);
        Ok(())
    }
    pub fn inject_host(
        &mut self,
        host: Box<dyn Host>,
        capabilities: BTreeSet<String>,
    ) -> Result<(), Error> {
        if self.phase == Phase::Disposed {
            return Err(Error::Disposed);
        }
        if self.phase == Phase::Running {
            return Err(Error::Invalid("cannot replace running host"));
        }
        self.host = Some(host);
        self.available_host = capabilities;
        // A replacement host changes the execution epoch: never replay old success.
        self.completed.clear();
        self.command_results.clear();
        Ok(())
    }
    pub fn host(&self) -> Result<&dyn Host, Error> {
        self.host
            .as_deref()
            .ok_or_else(|| Error::MissingHost("host".into()))
    }
    pub fn register(
        &mut self,
        def: ServiceDefinition,
        service: impl NativeService + 'static,
    ) -> Result<(), Error> {
        if self.phase != Phase::Created {
            return Err(Error::Invalid("registration is closed"));
        }
        let id = def.id.clone();
        self.registry.register(def)?;
        self.services.insert(id, Box::new(service));
        Ok(())
    }
    /// Install a service only when the injected host advertises all requirements.
    /// A skipped service is never registered or considered during app startup.
    pub fn register_if_host(
        &mut self,
        required: &BTreeSet<String>,
        def: ServiceDefinition,
        service: impl NativeService + 'static,
    ) -> Result<bool, Error> {
        if self.phase != Phase::Created {
            return Err(Error::Invalid("registration is closed"));
        }
        if !required.is_subset(&self.available_host) {
            return Ok(false);
        }
        self.register(def, service)?;
        Ok(true)
    }
    pub fn register_krnl<F>(&mut self, def: ServiceDefinition, function: F) -> Result<(), Error>
    where
        F: Functionality<Data, Data, String> + Send + 'static,
    {
        self.register(def, KrnlBinding::new(function))
    }
    pub fn discover(&self, cap: &str) -> Vec<String> {
        self.registry
            .discover(cap)
            .iter()
            .map(|s| s.id.clone())
            .collect()
    }
    pub fn state(&self, id: &str) -> Result<ServiceState, Error> {
        Ok(self.registry.state(id)?)
    }
    fn order(&self) -> Result<Vec<String>, Error> {
        let mut result = Vec::new();
        let mut seen = BTreeSet::new();
        for id in self.services.keys() {
            for dep in self.registry.dependency_order(id)? {
                if seen.insert(dep.clone()) {
                    result.push(dep);
                }
            }
        }
        Ok(result)
    }
    /// Failed startup can leave resources owned even when the service reports an error.
    /// Retain its handle and running dependencies until cleanup succeeds.
    fn rollback_failed_start(&mut self, id: String, reason: String) -> Error {
        let cleanup = self
            .services
            .get_mut(&id)
            .map(|service| service.stop())
            .unwrap_or_else(|| Err("missing service during rollback".into()));
        if let Err(cleanup_reason) = cleanup {
            self.pending_start_cleanup = Some(id.clone());
            self.phase = Phase::Degraded;
            return Error::Service {
                id,
                operation: "start_rollback",
                reason: format!("startup: {reason}; cleanup: {cleanup_reason}"),
            };
        }
        match self.stop() {
            Ok(()) => Error::Service {
                id,
                operation: "start",
                reason,
            },
            Err(rollback_reason) => Error::Service {
                id,
                operation: "start_rollback",
                reason: format!("startup: {reason}; rollback: {rollback_reason:?}"),
            },
        }
    }
    pub fn start(&mut self) -> Result<(), Error> {
        if self.phase == Phase::Disposed {
            return Err(Error::Disposed);
        }
        if self.phase == Phase::Running {
            return Ok(());
        }
        if self.phase == Phase::Degraded {
            return Err(Error::Invalid("stop recovery required before restart"));
        }
        for cap in &self.required_host {
            if self.host.is_none() || !self.available_host.contains(cap) {
                return Err(Error::MissingHost(cap.clone()));
            }
        }
        let order = self.order()?;
        for id in order {
            if self.registry.state(&id)? == ServiceState::Registered {
                self.registry.transition(&id, ServiceState::Initialized)?;
            }
            let result = self
                .services
                .get_mut(&id)
                .ok_or_else(|| Error::MissingService(id.clone()))?
                .start();
            if let Err(reason) = result {
                return Err(self.rollback_failed_start(id, reason));
            }
            if let Err(err) = self.registry.transition(&id, ServiceState::Running) {
                return Err(self.rollback_failed_start(id, format!("registry: {err:?}")));
            }
            self.started.push(id);
        }
        self.phase = Phase::Running;
        Ok(())
    }
    pub fn stop(&mut self) -> Result<(), Error> {
        if self.phase == Phase::Disposed {
            return Err(Error::Disposed);
        }
        // An incompletely started service may still own resources. Always retry
        // its cleanup before stopping any running dependencies.
        if let Some(id) = self.pending_start_cleanup.clone() {
            let result = self
                .services
                .get_mut(&id)
                .ok_or_else(|| Error::MissingService(id.clone()))?
                .stop();
            if let Err(reason) = result {
                self.phase = Phase::Degraded;
                return Err(Error::Service {
                    id,
                    operation: "stop_startup_failure",
                    reason,
                });
            }
            self.pending_start_cleanup = None;
        }
        // Fail fast: never stop a dependency while a dependent failed to stop.
        // Retain the remaining prefix for an explicit recovery attempt.
        let pending = self.started.clone();
        for index in (0..pending.len()).rev() {
            let id = &pending[index];
            let outcome = self
                .services
                .get_mut(id)
                .ok_or_else(|| Error::MissingService(id.clone()))?
                .stop();
            if let Err(reason) = outcome {
                self.started = pending[..=index].to_vec();
                self.phase = Phase::Degraded;
                return Err(Error::Service {
                    id: id.clone(),
                    operation: "stop",
                    reason,
                });
            }
            if let Err(e) = self.registry.transition(id, ServiceState::Stopped) {
                self.started = pending[..=index].to_vec();
                self.phase = Phase::Degraded;
                return Err(Error::Registry(e));
            }
        }
        self.started.clear();
        self.phase = Phase::Stopped;
        // Correlation idempotency holds within one running epoch, not across
        // stopped services or a different host/transport environment.
        self.completed.clear();
        self.command_results.clear();
        Ok(())
    }
    pub fn dispose(&mut self) -> Result<(), Error> {
        if self.phase == Phase::Disposed {
            return Ok(());
        }
        self.stop()?;
        // A never-started graph can have unresolved dependencies. No service is
        // running, so dispose registered handles in stable lexical order.
        let order = self
            .order()
            .unwrap_or_else(|_| self.services.keys().cloned().collect());
        for id in order.into_iter().rev() {
            // Retry after a partial disposal must not transition a disposed service twice.
            if self.registry.state(&id)? == ServiceState::Disposed {
                continue;
            }
            self.services
                .get_mut(&id)
                .ok_or_else(|| Error::MissingService(id.clone()))?
                .dispose()
                .map_err(|reason| Error::Service {
                    id: id.clone(),
                    operation: "dispose",
                    reason,
                })?;
            self.registry.transition(&id, ServiceState::Disposed)?;
        }
        let roots: Vec<String> = self
            .ui
            .controls
            .snapshot()
            .into_iter()
            .filter(|w| w.parent.is_none())
            .map(|w| w.id.clone())
            .collect();
        for root in roots {
            self.unmount_widget(&root)?;
        }
        self.phase = Phase::Disposed;
        self.completed.clear();
        Ok(())
    }
    /// App facade delegates service-owned work to KrnlRS.
    pub fn invoke(&mut self, id: &str, input: Data) -> Result<Data, Error> {
        if self.phase != Phase::Running {
            return Err(Error::NotRunning);
        }
        if self.registry.state(id)? != ServiceState::Running {
            return Err(Error::NotRunning);
        }
        self.services
            .get_mut(id)
            .ok_or_else(|| Error::MissingService(id.into()))?
            .invoke(input)
            .map_err(|reason| Error::Service {
                id: id.into(),
                operation: "invoke",
                reason,
            })
    }
    pub fn bind_widget(&mut self, widget: Widget, service: &str) -> Result<(), Error> {
        if self.registry.definition(service).is_none() {
            return Err(Error::MissingService(service.into()));
        }
        let id = widget.id.clone();
        self.ui
            .mount(widget)
            .map_err(|e| Error::Ui(format!("{e:?}")))?;
        self.bindings.insert(id, service.into());
        Ok(())
    }
    pub fn unmount_widget(&mut self, id: &str) -> Result<usize, Error> {
        let count = self
            .ui
            .dispose_subtree(id)
            .map_err(|e| Error::Ui(format!("{e:?}")))?;
        self.bindings
            .retain(|w, _| self.ui.controls.get(w).is_some());
        self.command_results
            .retain(|w, _| self.ui.controls.get(w).is_some());
        Ok(count)
    }
    /// Host-observed action is validated through Floks/Frnl before a bound Skipo command.
    /// Completion and failure are recorded in the actual Frnl semantic entity.
    pub fn dispatch_widget(
        &mut self,
        id: &str,
        action: UiAction,
        payload: Data,
    ) -> Result<Data, Error> {
        if self.phase != Phase::Running {
            return Err(Error::NotRunning);
        }
        let service = self
            .bindings
            .get(id)
            .cloned()
            .ok_or_else(|| Error::Ui("unbound widget".into()))?;
        self.ui
            .dispatch(id, action)
            .map_err(|e| Error::Ui(format!("{e:?}")))?;
        let result = self.invoke(&service, payload);
        let (success, output, error) = match &result {
            Ok(data) => (true, data.clone(), Data::Null),
            Err(reason) => (false, Data::Null, Data::Text(format!("{reason:?}"))),
        };
        self.ui
            .runtime
            .set_data(id, "command_success", Data::Bool(success))
            .map_err(|e| Error::Ui(format!("{e:?}")))?;
        self.ui
            .runtime
            .set_data(id, "command_output", output)
            .map_err(|e| Error::Ui(format!("{e:?}")))?;
        self.ui
            .runtime
            .set_data(id, "command_error", error)
            .map_err(|e| Error::Ui(format!("{e:?}")))?;
        self.command_results.insert(id.into(), result.clone());
        result
    }
    pub fn workflow_plan(&self, flow: &Workflow) -> Result<Vec<String>, Error> {
        if flow.id.trim().is_empty() || flow.steps.is_empty() {
            return Err(Error::Invalid("empty workflow"));
        }
        let mut nodes = BTreeMap::new();
        for step in &flow.steps {
            if step.id.trim().is_empty()
                || step.service.trim().is_empty()
                || nodes.insert(step.id.as_str(), step).is_some()
            {
                return Err(Error::Invalid("invalid or duplicate workflow step"));
            }
            if self.registry.definition(&step.service).is_none() {
                return Err(Error::MissingService(step.service.clone()));
            }
            if step.retries > 3 || (step.retries > 0 && !step.idempotent) {
                return Err(Error::Invalid("unsafe retry policy"));
            }
        }
        let mut waiting: BTreeSet<&str> = nodes.keys().copied().collect();
        let mut done = BTreeSet::new();
        let mut order = Vec::new();
        while !waiting.is_empty() {
            let ready: Vec<&str> = waiting
                .iter()
                .copied()
                .filter(|id| {
                    nodes[id]
                        .dependencies
                        .iter()
                        .all(|dep| done.contains(dep.as_str()))
                })
                .collect();
            if ready.is_empty() {
                return Err(Error::Invalid("missing dependency or cycle"));
            }
            for id in ready {
                let predecessor = match &nodes[id].input {
                    Input::Literal(_) => None,
                    Input::FromStep(source) => Some(source),
                    Input::FromField {
                        step: source,
                        field,
                    } => {
                        if field.trim().is_empty() {
                            return Err(Error::Invalid("empty output field"));
                        }
                        Some(source)
                    }
                };
                if let Some(source) = predecessor {
                    if !nodes[id].dependencies.contains(source) {
                        return Err(Error::Invalid("implicit output dependency"));
                    }
                }
                waiting.remove(id);
                done.insert(id);
                order.push(id.into());
            }
        }
        Ok(order)
    }
    /// Synchronous host-drained DAG: cancellation checks run between operations.
    pub fn execute_workflow(
        &mut self,
        flow: &Workflow,
        correlation: &str,
        cancelled: &AtomicBool,
    ) -> Result<BTreeMap<String, Data>, Error> {
        if self.phase != Phase::Running {
            return Err(Error::NotRunning);
        }
        if correlation.trim().is_empty() {
            return Err(Error::Invalid("missing correlation ID"));
        }
        let order = self.workflow_plan(flow)?;
        if cancelled.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        let key = format!("{}:{correlation}", flow.id);
        if let Some((existing, outputs)) = self.completed.get(&key) {
            if existing != flow {
                return Err(Error::Invalid("correlation reused for changed workflow"));
            }
            return Ok(outputs.clone());
        }
        let mut outputs = BTreeMap::new();
        for id in order {
            if cancelled.load(Ordering::Acquire) {
                return Err(Error::Cancelled);
            }
            let step = flow
                .steps
                .iter()
                .find(|s| s.id == id)
                .ok_or(Error::Invalid("step missing"))?;
            let input =
                match &step.input {
                    Input::Literal(v) => v.clone(),
                    Input::FromStep(source) => {
                        outputs
                            .get(source)
                            .cloned()
                            .ok_or_else(|| Error::Workflow {
                                step: id.clone(),
                                reason: "missing predecessor output".into(),
                            })?
                    }
                    Input::FromField {
                        step: source,
                        field,
                    } => match outputs.get(source) {
                        Some(Data::Object(properties)) => properties
                            .get(field)
                            .cloned()
                            .ok_or_else(|| Error::Workflow {
                                step: id.clone(),
                                reason: "missing output field".into(),
                            })?,
                        _ => {
                            return Err(Error::Workflow {
                                step: id.clone(),
                                reason: "predecessor output is not an object".into(),
                            })
                        }
                    },
                };
            let (service, retries) = (step.service.clone(), step.retries);
            let mut output = None;
            let mut last_error = String::new();
            for _ in 0..=retries {
                if cancelled.load(Ordering::Acquire) {
                    return Err(Error::Cancelled);
                }
                match self.invoke(&service, input.clone()) {
                    Ok(value) => {
                        output = Some(value);
                        break;
                    }
                    Err(e) => {
                        last_error = format!("{e:?}");
                    }
                }
            }
            let value = output.ok_or_else(|| Error::Workflow {
                step: id.clone(),
                reason: last_error,
            })?;
            outputs.insert(id, value);
        }
        self.completed.insert(key, (flow.clone(), outputs.clone()));
        Ok(outputs)
    }
}
