"""DolphinBench harness for dostoevsky-mem: the five methods of docs/DRIVER_CONTRACT.md (dolphinbench 81cb6f8).

Only a scripted model is wired in, so nothing here can spend money. A real model is one function,
`model(messages, tools) -> {"content", "tool_calls": [{"id", "name", "arguments"}], "usage": {"input_tokens",
"output_tokens"}}`, to be added once the configuration is chosen.

Each dated history message is stored before its conversation starts, so the store and the memory tool list exist
from the first message. During tests the agent gets the read-only memory server and nothing that writes.
`harness` and `examples` are DolphinBench's packages: run with its checkout on PYTHONPATH.
"""

import asyncio
import hashlib
import json
import os
from pathlib import Path

from mcp_stdio import Stdio
from memory_store import MemoryStores

MAX_TURNS = 12
# A search hit names a record but carries neither its text nor the offset mem_fetch_slice takes, so the driver adds this.
GET = {"name": "mem_get", "description": "Read the stored text of a mem_search result, by its revision_id and order.",
       "parameters": {"type": "object", "properties": {"revision_id": {"type": "string"}, "order": {"type": "integer"}},
                      "required": ["revision_id", "order"], "additionalProperties": False}}
SYSTEM = ("You are an assistant with simulated apps and a long-term memory of the user's earlier messages. "
          "Search the memory when the request depends on anything said before.")


class BenchmarkHarness:
    def __init__(self, options, work_dir, model=None):
        self.options = options
        self.work_dir = Path(work_dir)
        self.stores = MemoryStores(options["dostoevsky_bin"], self.work_dir / "memory")
        self.model = model
        self.ledger = self.work_dir / "usage.jsonl"

    def identity(self):
        return {"memory": "dostoevsky-mem", "binary_sha256": hashlib.sha256(Path(self.stores.bin).read_bytes()).hexdigest(),
                "driver_tools": [GET],
                "model": self.options["model"], "prices_usd_per_million": self.options["prices_usd_per_million"],
                "system_prompt": SYSTEM, "max_turns": MAX_TURNS}

    def run_interaction(self, request):
        from examples.mcp_connection import connect_apps  # needs DolphinBench's `mcp` package

        async def run():
            async with connect_apps(request.apps) as apps:
                return await self.run_agent(request, (await apps.list_tools()).tools, apps.call_tool)

        return asyncio.run(run())

    async def run_agent(self, request, tools, call_app):
        from harness.adapter import InteractionRecord

        if self.model is None:
            raise NotImplementedError("no model is configured: the configuration is not yet chosen")
        if request.phase == "ingestion":
            self.stores.ingest_interaction(request)
        server = self.stores.mcp_server(request.persona)
        with Stdio(server["command"], server["args"]) as memory:
            memory_tools = memory.request("tools/list")["tools"]
            offered = [{"name": t["name"], "description": t.get("description", ""), "parameters": t["inputSchema"]}
                       for t in memory_tools]
            offered += [{"name": t.name, "description": t.description or "", "parameters": t.inputSchema} for t in tools]
            offered.append(GET)
            names = {t["name"] for t in memory_tools} | {GET["name"]}
            if names & {t.name for t in tools}:
                raise RuntimeError("an app tool has the same name as a memory tool")
            messages = [{"role": "system", "content": SYSTEM}, {"role": "user", "content": request.dated_message}]
            for _ in range(MAX_TURNS):
                reply = self.model(messages, offered)
                self._charge(request, reply["usage"])
                answer = {"role": "assistant", "content": reply.get("content") or "", "usage": reply["usage"]}
                if reply.get("tool_calls"):
                    answer["tool_calls"] = reply["tool_calls"]
                messages.append(answer)
                if not reply.get("tool_calls"):
                    return InteractionRecord({"model": self.options["model"], "tools": offered}, messages)
                for call in reply["tool_calls"]:
                    if call["name"] == GET["name"]:
                        result = self.stores.get(request.persona, **call["arguments"])
                    elif call["name"] in names:
                        result = memory.request("tools/call", {"name": call["name"], "arguments": call["arguments"]})
                    else:
                        result = await call_app(call["name"], call["arguments"])
                        result = result.model_dump(mode="json") if hasattr(result, "model_dump") else result
                    messages.append({"role": "tool", "tool_call_id": call["id"], "content": json.dumps(result)})
        raise RuntimeError(f"no final answer within {MAX_TURNS} turns")

    def freeze(self, persona):
        return self.stores.freeze(persona)

    def verify_checkpoint(self, persona, checkpoint):
        self.stores.verify_checkpoint(persona, checkpoint)

    def _charge(self, request, usage):
        """One durable line a model response, written before anything else can fail."""
        row = {"phase": request.phase, "persona": request.persona, "interaction_id": request.interaction_id,
               "input_tokens": usage["input_tokens"], "output_tokens": usage["output_tokens"]}
        self.work_dir.mkdir(parents=True, exist_ok=True)
        with open(self.ledger, "a", encoding="utf-8") as fh:
            fh.write(json.dumps(row) + "\n")
            fh.flush()
            os.fsync(fh.fileno())

    def total_cost_usd(self, phase):
        price = self.options["prices_usd_per_million"]
        rows = [json.loads(line) for line in self.ledger.read_text().splitlines()]
        mine = [r for r in rows if r["phase"] == phase]
        if not mine:
            raise RuntimeError(f"no usage recorded for phase {phase!r}")
        return sum(r["input_tokens"] * price["input"] + r["output_tokens"] * price["output"] for r in mine) / 1e6
