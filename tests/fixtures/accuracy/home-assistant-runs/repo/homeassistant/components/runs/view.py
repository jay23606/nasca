"""Run history views for Home Assistant."""

from __future__ import annotations

from typing import TypedDict

from homeassistant.components.http import HomeAssistantView


class RunSummary(TypedDict):
    id: str
    seed: int
    status: str


class RunDetail(TypedDict):
    id: str
    seed: int
    status: str
    message: str


class RunsView(HomeAssistantView):
    """List every run or create one."""

    url = "/api/runs"
    name = "api:runs"

    async def get(self, request) -> list[RunSummary]:
        return self.json([])

    async def post(self, request) -> RunSummary:
        return self.json({"id": "new", "seed": 0, "status": "queued"}, status_code=201)


class RunView(HomeAssistantView):
    """Read or delete one run by id."""

    url = "/api/runs/{run_id}"
    name = "api:run"
    requires_auth = True

    async def get(self, request, run_id) -> RunDetail:
        return self.json({"id": run_id})

    async def delete(self, request, run_id):
        return self.json_message("deleted", status_code=200)
