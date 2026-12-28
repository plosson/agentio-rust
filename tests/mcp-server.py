"""Loopback-only MCP server using the Python SDK's Streamable HTTP transport."""
import sys
from mcp.server.fastmcp import FastMCP
from mcp.types import ToolAnnotations
from typing import Literal

stateless = sys.argv[1] == "json"
server = FastMCP(
    "Inventory",
    host="127.0.0.1",
    port=8181,
    stateless_http=stateless,
    json_response=stateless,
    # A leaked session prevents the next client from initializing.
    max_sessions=None if stateless else 1,
    log_level="WARNING",
)
stock = {"tea": 12, "coffee": 9}


@server.tool(annotations=ToolAnnotations(readOnlyHint=True))
def checkStock(product: Literal["tea", "coffee"], quantities: list[int], reserve: bool = False) -> dict[str, int | str | bool]:
    """Check stock for a list of requested quantities."""
    if min(quantities) < 0:
        raise ValueError("Negative quantity")
    available = stock[product] - int(reserve)
    return {"product": product, "available": available, "enough": available >= sum(quantities)}


@server.tool(annotations=ToolAnnotations(readOnlyHint=False))
def setStock(product: Literal["tea", "coffee"], amount: int) -> str:
    """Replace the stock count."""
    stock[product] = amount
    return f"{product} = {amount}"


server.run(transport="streamable-http")
