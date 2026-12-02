use runact::{Actor, ActorContext, ActorError, Runtime};

/// Simple counter actor.
struct CounterActor {
    count: u64,
}

enum CounterMessage {
    _Increment,
    _Decrement,
    _GetValue,
}

impl Actor for CounterActor {
    type Message = CounterMessage;

    fn handle(&mut self, msg: CounterMessage, ctx: &mut ActorContext) -> Result<(), ActorError> {
        match msg {
            CounterMessage::_Increment => {
                self.count += 1;
                runact::log_info!("Incremented actor {} count {}", ctx.actor_id(), self.count);
            }
            CounterMessage::_Decrement => {
                self.count = self.count.saturating_sub(1);
                runact::log_info!("Decremented actor {} count {}", ctx.actor_id(), self.count);
            }
            CounterMessage::_GetValue => {
                runact::log_info!("GetValue actor {} count {}", ctx.actor_id(), self.count);
            }
        }
        Ok(())
    }
}

fn main() {
    // Optional std-only logging; RUNACT_LOG=info enables it.
    runact::log::init_from_env();
    runact::log_info!("Starting Runact runtime");

    // Create runtime
    let mut runtime = Runtime::new().expect("Failed to create runtime");

    // Spawn actors
    let actor1 = runtime
        .spawn(CounterActor { count: 0 })
        .expect("Failed to spawn actor1");
    let actor2 = runtime
        .spawn(CounterActor { count: 10 })
        .expect("Failed to spawn actor2");

    runact::log_info!("actors spawned: {} {}", actor1, actor2);

    // List actors
    let actors = runtime.list_actors().expect("Failed to list actors");
    runact::log_info!("active actors: {}", actors.len());

    // Shutdown
    runtime.shutdown().expect("Failed to shutdown");
    runact::log_info!("runtime shut down");
}
