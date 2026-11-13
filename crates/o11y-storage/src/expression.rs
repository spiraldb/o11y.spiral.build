//! Interoperability between public Vortex expressions and the SDK wire representation.
use prost::Message;
use spiral::Expression;
use spiral::api::scandal::ScandalError;
use vortex_array::expr::Expression as VortexExpression;
use vortex_array::expr::proto::ExprSerializeProtoExt;

/// Serialize public Vortex expressions for the SDK without linking platform engine crates.
pub trait VortexExpressionExt: Sized {
    /// Encode an expression and apply the SDK's structural bounds.
    fn new(expression: VortexExpression) -> Result<Self, ScandalError>;
}

impl VortexExpressionExt for Expression {
    fn new(expression: VortexExpression) -> Result<Self, ScandalError> {
        let mut pending = vec![(&expression, 1_usize)];
        let mut nodes = 0;
        while let Some((node, depth)) = pending.pop() {
            nodes += 1;
            if depth > Expression::MAX_DEPTH || nodes + pending.len() > Expression::MAX_NODES {
                return Err(ScandalError::InvalidArgument {
                    message: "expression exceeds SDK structural bounds".into(),
                });
            }
            pending.extend(node.children().iter().map(|child| (child, depth + 1)));
        }
        let proto =
            expression
                .serialize_proto()
                .map_err(|error| ScandalError::InvalidArgument {
                    message: error.to_string(),
                })?;
        Expression::from_bytes(&proto.encode_to_vec())
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use vortex_array::proto::expr::Expr;
    use vortex_session::VortexSession;

    pub(crate) trait DecodeExpression {
        fn to_vortex(&self, session: &VortexSession) -> VortexExpression;
    }
    impl DecodeExpression for Expression {
        fn to_vortex(&self, session: &VortexSession) -> VortexExpression {
            let proto = Expr::decode(self.to_bytes().unwrap().as_slice()).unwrap();
            VortexExpression::from_proto(&proto, session).unwrap()
        }
    }
}
