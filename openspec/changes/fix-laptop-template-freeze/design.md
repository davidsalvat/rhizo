# Design

## D1. Freeze once asleep

After `wait_for(.., b"ready\n", 1)` the workload steps the host until
`host.waits(template)` holds, then freezes it, the loop the server
workload uses for its `worker` templates. `Host::run_to_pause(..,
Pause::Waits)` would do the same, but the laptop already waits for
`ready` through `wait_for`, which also guards against a template that
never starts; keeping that and adding the loop is the smaller change and
matches the server's.

The forks need nothing more: a `Host::wake` that reaches an agent still on
its way to its sleep is kept for that sleep (design D5 of
`add-socket-wait-queues`).
