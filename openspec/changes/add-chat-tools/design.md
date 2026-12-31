# Design

## D1. A chat without tools (A)

- **The agent** is the same program, started as `chat URL MODEL no-tools`. Its requests carry no `tools`, and its system prompt says that it has none. The list of tools it offers is an argument of the conversation (D6 of `chat-agent-in-rust`), empty here: a call the model makes all the same is answered with `no tool named ...`, and one written into the text is text.
- **Its cell** has 32 MiB and may have no child: what the agent has for itself with a module beside it, without the module's half. It has no module policy, and `rhizo` loads no module for it.
- **Without Python.** A chat with no `--tools` first starts the kernel's CPython to load module `python`. When the kernel answers that it holds no such image, the chat says `no Python in this kernel: the agent has no tools` and goes on as with `--tools none`. Any other failure is still an error: a kernel with a Python that does not start is not one without.
- **`--agent python`** is the CPython agent with its own tools, so `--tools none` beside it is refused.
- **Leaving with `Ctrl-C`** ends `rhizo chat` and not its cell. The line that says the chat is ready now says so, with the `rhizo kill` that ends it. Whether it should end the cell is a change of its own.

Rejected: a second program for the agent without tools, since only its list and its prompt differ; and looking in the kernel for a Python before starting one, which would need a request that nothing else uses.
