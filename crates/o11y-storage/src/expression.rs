//! Bridge native Vortex predicates to the public SDK expression wire format.

use o11y_model::DomainError;
use prost::Message;
use spiral::Expression;
use vortex_array::expr::Expression as VortexExpression;
use vortex_array::expr::proto::ExprSerializeProtoExt;

/// Encode a public Vortex expression with the SDK structural bounds.
pub fn to_wire(expression: VortexExpression) -> Result<Expression, DomainError> {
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
        let proto = vortex_array::proto::expr::Expr::decode(bytes.as_slice())
            .map_err(|_| DomainError::Invalid)?;
        VortexExpression::from_proto(&proto, session).map_err(|_| DomainError::Invalid)
    }
}
