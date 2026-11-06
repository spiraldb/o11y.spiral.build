"""The resource column block every o11y table carries.

Each column maps to one or more OpenTelemetry semantic-convention resource attribute keys,
tried in order. All resource columns are nullable strings.
"""

from collections.abc import Mapping
from dataclasses import dataclass, field

import pyarrow as pa
from opentelemetry.proto.common.v1.common_pb2 import AnyValue
from opentelemetry.proto.resource.v1.resource_pb2 import Resource

from otel_schema.anyvalue import to_string

UNKNOWN_SERVICE = "unknown_service"


@dataclass(frozen=True)
class ResourceColumn:
    """A resource column: its name, Arrow type, source keys in priority order, and default."""

    name: str
    keys: tuple[str, ...]
    type: pa.DataType = field(default_factory=pa.string)
    default: str | None = None

    @property
    def field(self) -> pa.Field:
        return pa.field(self.name, self.type, nullable=True)


RESOURCE_COLUMNS: tuple[ResourceColumn, ...] = (
    ResourceColumn("service_name", ("service.name",), default=UNKNOWN_SERVICE),
    ResourceColumn("service_namespace", ("service.namespace",)),
    ResourceColumn("service_version", ("service.version",)),
    ResourceColumn("service_instance_id", ("service.instance.id",)),
    ResourceColumn(
        "deployment_environment", ("deployment.environment.name", "deployment.environment")
    ),
    ResourceColumn("k8s_cluster", ("k8s.cluster.name",)),
    ResourceColumn("k8s_namespace", ("k8s.namespace.name",)),
    ResourceColumn("k8s_pod", ("k8s.pod.name",)),
    ResourceColumn("k8s_container", ("k8s.container.name",)),
    ResourceColumn("k8s_deployment", ("k8s.deployment.name",)),
    ResourceColumn("k8s_node", ("k8s.node.name",)),
    ResourceColumn("host_name", ("host.name",)),
    ResourceColumn("cloud_provider", ("cloud.provider",)),
    ResourceColumn("cloud_region", ("cloud.region",)),
)

RESOURCE_FIELDS: tuple[pa.Field, ...] = tuple(column.field for column in RESOURCE_COLUMNS)


def resource_values(resource: Resource) -> dict[str, str | None]:
    """Extract the resource column values from an OTLP ``Resource``."""
    attributes: Mapping[str, AnyValue] = {kv.key: kv.value for kv in resource.attributes}
    values: dict[str, str | None] = {}
    for column in RESOURCE_COLUMNS:
        value = column.default
        for key in column.keys:
            if key in attributes:
                value = to_string(attributes[key])
                break
        values[column.name] = value
    return values
