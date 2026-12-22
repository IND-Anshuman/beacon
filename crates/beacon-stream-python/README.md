# beacon-stream

The streaming JSON and tool-call engine behind [llm-beacon](https://pypi.org/project/llm-beacon/).
Extract, repair and incrementally parse JSON and tool calls from LLM output. Pure,
deterministic, no dependencies.

```python
import beacon_stream as bs

bs.extract_json('Sure: {"intent": "cancel"}')       # {'intent': 'cancel'}
bs.repair_json("{'a': 1,}").value                    # {'a': 1}
bs.parse_partial('{"intent": "canc').value           # {'intent': 'canc'}

parser = bs.StreamParser()
for chunk in ['[1, 2', '3, 4', '5]']:
    print(parser.feed(chunk).committed)
```

Schema validation, redaction, templates and the rest of the block library live in
`llm-beacon`, which depends on this package.
