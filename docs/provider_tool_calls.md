# Provider tool-call streams

Model APIs stream a tool call as many small events: the call starts, its argument JSON arrives in string fragments, and the call ends. `ToolCallAccumulator` takes those events one at a time, as the provider sent them, and returns each call once it is complete, with its arguments parsed into an object.

```python
from beacon import ToolCallAccumulator

acc = ToolCallAccumulator("openai")      # or "openai_responses", "anthropic", "gemini"
for event in events:                      # each event as a dict
    for call in acc.push(event):
        dispatch(call["name"], call["arguments"])
for call in acc.finish():                 # anything still open when the stream ends
    dispatch(call["name"], call["arguments"])
```

Each completed call is `{"id", "name", "arguments", "index"}`. `id` is the provider's call id (`None` if it sent none), `arguments` is the parsed JSON object, and `index` is the provider's position for the call. You choose the provider explicitly; an unknown name raises `ValueError`. Events that are not about tool calls (text deltas, pings, usage) are ignored, so you can push the whole stream.

With an SDK, pass the event as a dict: `event.model_dump()` works for the OpenAI, Anthropic and `google-genai` Python SDKs (for Gemini, both the REST `functionCall` and the SDK's `function_call` spelling are read).

## OpenAI Chat Completions

Fragments arrive in `choices[].delta.tool_calls[]`. A call completes when a call with a higher `index` starts, when the choice reports a `finish_reason`, or at `finish()`.

```python
acc = ToolCallAccumulator("openai")
acc.push({"choices": [{"index": 0, "delta": {"tool_calls": [
    {"index": 0, "id": "call_1", "type": "function", "function": {"name": "get_weather", "arguments": ""}}]}}]})
acc.push({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "function": {"arguments": '{"city": "Pa'}}]}}]})
acc.push({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "function": {"arguments": 'ris"}'}}]}}]})
acc.push({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]})
# [{'id': 'call_1', 'name': 'get_weather', 'arguments': {'city': 'Paris'}, 'index': 0}]
```

## OpenAI Responses API

`response.output_item.added` (an item of type `function_call`) starts a call, `response.function_call_arguments.delta` appends to it, and `response.function_call_arguments.done` completes it. `id` is the item's `call_id`, the value you send back with the function output.

```python
acc = ToolCallAccumulator("openai_responses")
acc.push({"type": "response.output_item.added", "output_index": 0, "item": {
    "type": "function_call", "id": "fc_1", "call_id": "call_a", "name": "search", "arguments": ""}})
acc.push({"type": "response.function_call_arguments.delta", "item_id": "fc_1", "output_index": 0, "delta": '{"q": "rust"}'})
acc.push({"type": "response.function_call_arguments.done", "item_id": "fc_1", "output_index": 0,
          "arguments": '{"q": "rust"}'})
# [{'id': 'call_a', 'name': 'search', 'arguments': {'q': 'rust'}, 'index': 0}]
```

## Anthropic Messages

`content_block_start` with a `tool_use` block starts a call, each `input_json_delta` appends its `partial_json`, and `content_block_stop` completes it. A tool with no input sends no deltas; its arguments are `{}`.

```python
acc = ToolCallAccumulator("anthropic")
acc.push({"type": "content_block_start", "index": 1,
          "content_block": {"type": "tool_use", "id": "toolu_1", "name": "get_weather", "input": {}}})
acc.push({"type": "content_block_delta", "index": 1,
          "delta": {"type": "input_json_delta", "partial_json": '{"city": "San Francisco"}'}})
acc.push({"type": "content_block_stop", "index": 1})
# [{'id': 'toolu_1', 'name': 'get_weather', 'arguments': {'city': 'San Francisco'}, 'index': 1}]
```

## Gemini

Each `functionCall` part in `candidates[].content.parts[]` carries a whole call, so it completes on the push that carries it. Calls can arrive across several chunks; every part is a new call, numbered in arrival order.

```python
acc = ToolCallAccumulator("gemini")
acc.push({"candidates": [{"content": {"role": "model", "parts": [
    {"functionCall": {"name": "get_weather", "args": {"city": "Paris"}}}]}}]})
# [{'id': None, 'name': 'get_weather', 'arguments': {'city': 'Paris'}, 'index': 0}]
```

## Watching calls stream

`partial()` lists every call seen so far, in arrival order, each with a `complete` flag. In-progress arguments are read with [`parse_partial`](blocks_reference.md#parse_partial), so a UI can show them as they grow:

```python
acc.partial()
# [{'id': 'toolu_1', 'name': 'get_weather', 'arguments': {'city': 'San'}, 'index': 1, 'complete': False}]
```

`push` only appends fragments; the arguments are parsed once, when the call completes. The total work is linear in the bytes received. `partial()` re-reads the open calls each time you call it, so call it when you render, not on every event.

## Errors and guarantees

- **Fragment invariance.** Splitting the same argument string into any fragments gives the same completed calls. It is property-tested.
- **Invalid arguments are errors.** Argument text that is not one JSON object raises `MalformedOutputError` with code `tool_call.invalid_arguments`, positioned in the argument text. It is never replaced with `{}`. Empty argument text (no fragments) means `{}`.
- **No lost calls.** The failing call is dropped. Calls that completed before the error in the same event are returned by the next `push` or `finish`.
- A call with no name raises `tool_call.invalid_name`. An event whose tool-call fields have the wrong type, or that refers to a call that never started, raises `tool_call.invalid_event`. Pushing after `finish()` raises an error.

## From JavaScript and C

The npm packages (`llm-beacon` and `beacon-stream`) export the same class. `push` takes a parsed event object:

```js
import { init, ToolCallAccumulator } from 'llm-beacon';

await init();
const acc = new ToolCallAccumulator('anthropic');
for (const event of events) for (const call of acc.push(event)) dispatch(call.name, call.arguments);
acc.finish();
```

`beacon-ffi` exposes it as a handle that takes each event as JSON text and returns canonical JSON text:

```c
BeaconToolCallAccumulator *acc = beacon_tool_call_accumulator_new("anthropic");
char *done = beacon_tool_call_accumulator_push(acc, event_json);   /* [ {id, name, arguments, index} ] */
beacon_string_free(done);
char *rest = beacon_tool_call_accumulator_finish(acc);
beacon_string_free(rest);
beacon_tool_call_accumulator_free(acc);
```

Python, JavaScript and the C ABI return byte-identical results; the conformance corpus has one recorded stream per provider.

> **Note:** `ToolCallAccumulator` reads structured provider events. For tool calls written into the model's **text** (Hermes tags, Mistral, Llama, harmony, ...), use `StreamToolCalls`.
