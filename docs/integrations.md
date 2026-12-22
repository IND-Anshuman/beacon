# Integrations

All integrations are optional. `import beacon` never imports a framework.

| Framework | Extra | Module (`beacon.integrations.…`) | Main API |
| --- | --- | --- | --- |
| OpenAI SDK | `[openai]` (optional, duck-typed) | `openai_sdk` | `validated_completion`, `avalidated_completion`, `validated_tool_call` |
| Anthropic SDK | `[anthropic]` (optional, duck-typed) | `anthropic_sdk` | `validated_completion`, `avalidated_completion`, `validated_tool_call` |
| Google Gemini | `[gemini]` (optional, duck-typed) | `gemini_sdk` | `validated_completion`, `avalidated_completion`, `validated_tool_call` |
| LiteLLM | `[litellm]` | `litellm` | `validated_completion`, `avalidated_completion`, `validated_tool_call` |
| LangChain | `[langchain]` | `langchain` | `BeaconPromptTemplate`, `BeaconJsonOutputParser`, `BeaconCallbackHandler` |
| LlamaIndex | `[llamaindex]` | `llamaindex` | `BeaconOutputParser` |
| Pydantic AI | `[pydantic-ai]` (optional, duck-typed) | `pydantic_ai` | `BeaconValidator` |
| DSPy | `[dspy]` | `dspy` | `BeaconJSONAdapter`, `BeaconValidateSchema` |
| OpenAI Agents SDK | `[openai-agents]` (optional, duck-typed) | `openai_agents` | `tool_schemas`, `validated_tool_call`, `validated_output` |
| MCP | `[mcp]` (optional, duck-typed) | `mcp` | `tool_schemas`, `parse_call`, `validate_call`, `result_json` |
| Haystack | `[haystack]` | `haystack` | `validate_replies` (no extra needed), `output_validator` |
| CrewAI | `[crewai]` (optional, duck-typed) | `crewai` | `raw_text`, `parse_output` |
| AutoGen | `[autogen]` (optional, duck-typed) | `autogen` | `validated_tool_call`, `parse_output` |
| Agno | `[agno]` (optional, duck-typed) | `agno` | `validated_tool_call`, `parse_output` |
| smolagents | `[smolagents]` (optional, duck-typed) | `smolagents` | `tool_schemas`, `parse_final_answer` |
| Strands Agents | `[strands]` (optional, duck-typed) | `strands` | `tool_schemas`, `parse_tool_use`, `validated_tool_call`, `result_json` |
| Semantic Kernel | `[semantic-kernel]` (optional, duck-typed) | `semantic_kernel` | `validated_tool_call`, `result_json` |
| OpenTelemetry | `[otel]` | `otel` | `traced_run`, `atraced_run` |

Install an extra with `pip install "llm-beacon[langchain]"`. A duck-typed
integration reads the framework's objects by attribute and never imports the
framework, so its extra is only needed for the framework itself.

The sections below cover OpenAI, LangChain, LlamaIndex, Pydantic AI and DSPy
in depth. The others are
documented in their module docstrings (`help(beacon.integrations.mcp)`).

**Tier 1** (eight integrations): OpenAI, Anthropic, Gemini, LiteLLM,
LangChain, Pydantic AI, LlamaIndex and DSPy. CI tests each against the real
package: openai 2.x, langchain-core 1.x, llama-index-core 0.14, pydantic-ai 2.x
and dspy 3.x on every change, and anthropic, google-genai and litellm through
`tests/test_integration_*_real.py`. Those three files build the SDK's own
response types offline (no network, no API key) and are skipped when the SDK
isn't installed. A weekly job (integrations-weekly.yml) installs the latest
release of every extra, runs all integration tests and opens or updates one
issue, "Weekly integrations: failures", when something breaks.

**Experimental** (the other ten): OpenAI Agents SDK, MCP, Haystack, CrewAI,
AutoGen, Agno, smolagents, Strands Agents, Semantic Kernel and OpenTelemetry.
They are tested only against fake objects shaped like the framework's, so a
framework release that changes its output objects can break them without CI
noticing.

## OpenAI SDK

```python
from openai import OpenAI, AsyncOpenAI
from beacon.integrations.openai_sdk import validated_completion, avalidated_completion, validated_tool_call

client = OpenAI()
result = validated_completion(
    client,
    model="gpt-4o",
    messages=[{"role": "user", "content": "Classify: I want to cancel"}],
    schema={"type": "object", "properties": {"intent": {"type": "string"}}, "required": ["intent"]},
)

result = await avalidated_completion(AsyncOpenAI(), model="gpt-4o", messages=[...], output_model=Intent)
```

* `schema` defaults to `output_model.model_json_schema()`. With
  `output_model`, a model instance is returned.
* Failures raise `MalformedOutputError` / `SchemaValidationError` with
  `.raw` set to the model text. Refusals and empty content raise
  `MalformedOutputError(code="openai.no_content")`.
* `create=client.responses.create` switches to the Responses API (reads
  `output_text`).
* `validated_tool_call(response, tool_schemas={...})` returns
  `[{"name", "arguments"}]` from native `tool_calls`, parsing their JSON-string
  arguments strictly. If there are none, it parses tool calls from the message
  text. Optionally validates each call's arguments per tool.

Any OpenAI-compatible client works (Azure, vLLM, LiteLLM, test fakes).

## LangChain

```python
from beacon.integrations.langchain import BeaconPromptTemplate, BeaconJsonOutputParser, BeaconCallbackHandler

prompt = BeaconPromptTemplate.from_template("Classify: <msg>{message}</msg>")
parser = BeaconJsonOutputParser(pydantic_object=Intent)        # or json_schema=..., pydantic_schema=...
chain = prompt | ChatOpenAI(model="gpt-4o") | parser
chain.invoke({"message": "I want to cancel"})                   # -> Intent(...)
```

* `BeaconPromptTemplate`: input variables are inferred, values are
  XML-escaped (`escape=`), missing variables raise `MissingVariableError`, and
  extra chain inputs are ignored, as LangChain expects.
* `BeaconJsonOutputParser`: strict extraction plus validation. Failures raise
  LangChain's `OutputParserException` (so `with_retry` and fixing parsers
  work), with the beacon error as `.beacon_error` and `__cause__`.
  `get_format_instructions()` is deterministic.
* Format instructions contain JSON braces, so don't concatenate them into
  the template. Pass them as a partial and insert them unescaped:

  ```python
  prompt = BeaconPromptTemplate(
      template="<q>{question}</q>\n\n{format_instructions!raw}",
      partial_variables={"format_instructions": parser.get_format_instructions()},
  )
  ```
* `BeaconCallbackHandler(schema=...)`: for every LLM response in a run,
  records `{run_id, text_hash, json_found, source, valid, errors, error_code}`
  in `.records` and logs it on `beacon.integrations.langchain`.

## LlamaIndex

```python
from llama_index.core.output_parsers import PydanticOutputParser
from beacon.integrations.llamaindex import BeaconOutputParser

parser = BeaconOutputParser(PydanticOutputParser(QueryResponse))
query_engine = index.as_query_engine(output_parser=parser)
```

The parser subclasses LlamaIndex's `BaseOutputParser`. `format()` delegates
to the wrapped parser, so its prompt instructions are kept, and `parse()`
uses beacon's strict extraction and validation and returns a
`QueryResponse`. You can also pass `output_cls=` or `json_schema=` directly.

## Pydantic AI

```python
from pydantic_ai import Agent
from beacon.integrations.pydantic_ai import BeaconValidator

agent = Agent("openai:gpt-4o", output_type=Intent)
agent.output_validator(BeaconValidator(Intent))
```

(Pydantic AI has no `result_validator=` keyword. Validators are registered
with the `output_validator` decorator/method.)

* Checks model outputs against the model's schema, or against a stricter
  JSON Schema you pass instead (e.g. with `enum`s or bounds the model class
  doesn't express).
* For `output_type=str` agents, it extracts and validates JSON from the text
  and returns the parsed value.
* On failure it raises `ModelRetry` with beacon's stable message, so the
  agent re-asks the model with precise feedback. Pass `retry=False` to get
  the beacon exception instead.

## DSPy

```python
import dspy
from beacon.integrations.dspy import BeaconJSONAdapter, BeaconValidateSchema

dspy.configure(lm=dspy.LM("openai/gpt-4o"), adapter=BeaconJSONAdapter())

class IntentModule(dspy.Module):
    def __init__(self):
        super().__init__()
        self.extract = dspy.ChainOfThought(IntentSignature)
        self.validate = BeaconValidateSchema(IntentSignature)

    def forward(self, message):
        return self.validate(self.extract(message=message))
```

* `BeaconJSONAdapter` subclasses `dspy.JSONAdapter`. It keeps DSPy's prompt
  formatting and replaces parsing with `extract_json(kind="object")`. Missing
  or malformed fields raise DSPy's `AdapterParseError`, which feeds DSPy's
  own retry and fallback. Values are then converted to the field annotations
  by DSPy's `parse_value`. That conversion is DSPy's behaviour, not
  beacon's.
* `BeaconValidateSchema(signature)` builds a JSON Schema from the
  signature's output fields (via Pydantic) and validates predictions against
  it. A JSON Schema mapping also works.

DSPy's adapter API is internal and changes between releases. The adapter is
tested against DSPy 3.x.
