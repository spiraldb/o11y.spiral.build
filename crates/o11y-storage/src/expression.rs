//! Bridge native Vortex predicates to the public SDK expression wire format.

use o11y_model::DomainError;
use prost::Message;
use spiral::Expression;
#[cfg(test)]
use vortex_array::proto::expr::Expr as ProtoExpr;
use vortex_expr::Expression as VortexExpression;
use vortex_expr::proto::ExprSerializeProtoExt;
#[cfg(test)]
use vortex_expr::{and, or};

pub(crate) fn to_wire(expression: VortexExpression) -> Result<Expression, DomainError> {
    let mut pending = vec![(&expression, 1usize)];
    let mut nodes = 0;
    while let Some((node, depth)) = pending.pop() {
        nodes += 1;
        if nodes + pending.len() + node.children().len() > Expression::MAX_NODES
            || depth > Expression::MAX_DEPTH
        {
            return Err(DomainError::Invalid);
        }
        pending.extend(node.children().iter().map(|child| (child, depth + 1)));
    }
    let proto = expression
        .serialize_proto()
        .map_err(|_| DomainError::Invalid)?;
    Expression::from_bytes(&proto.encode_to_vec()).map_err(|_| DomainError::Invalid)
}

/// A session that evaluates the expressions this crate writes: Vortex's expression, function and
/// temporal plugins, as ScanDAL registers them.
#[cfg(test)]
pub(crate) fn test_session() -> vortex_session::VortexSession {
    let session = vortex_session::VortexSession::empty();
    vortex_expr::initialize(&session);
    vortex_functions::initialize(&session);
    vortex_temporal::initialize(&session);
    session
}

#[cfg(test)]
pub(crate) trait DecodeVortex {
    fn to_vortex(
        &self,
        session: &vortex_session::VortexSession,
    ) -> Result<VortexExpression, DomainError>;
}

#[cfg(test)]
impl DecodeVortex for Expression {
    fn to_vortex(
        &self,
        session: &vortex_session::VortexSession,
    ) -> Result<VortexExpression, DomainError> {
        let bytes = self.to_bytes().map_err(|_| DomainError::Invalid)?;
        let proto = ProtoExpr::decode(bytes.as_slice()).map_err(|_| DomainError::Invalid)?;
        decode(&proto, session)
    }
}

/// The `vortex.binary` conjunctions and disjunctions that the SDK's `Expression::and` writes.
/// ScanDAL reads them through its legacy reader; plain Vortex sessions no longer do.
#[cfg(test)]
#[derive(Clone, PartialEq, Message)]
struct LegacyBinaryOptions {
    #[prost(int32, tag = "1")]
    op: i32,
}

#[cfg(test)]
fn decode(
    proto: &ProtoExpr,
    session: &vortex_session::VortexSession,
) -> Result<VortexExpression, DomainError> {
    const LEGACY_AND: i32 = 6;
    const LEGACY_OR: i32 = 7;
    if proto.id != "vortex.binary" {
        return VortexExpression::from_proto(proto, session).map_err(|_| DomainError::Invalid);
    }
    let [lhs, rhs] = proto.children.as_slice() else {
        return Err(DomainError::Invalid);
    };
    let (lhs, rhs) = (decode(lhs, session)?, decode(rhs, session)?);
    let options = LegacyBinaryOptions::decode(proto.metadata.as_deref().unwrap_or_default())
        .map_err(|_| DomainError::Invalid)?;
    match options.op {
        LEGACY_AND => Ok(and(lhs, rhs)),
        LEGACY_OR => Ok(or(lhs, rhs)),
        _ => Err(DomainError::Invalid),
    }
}
