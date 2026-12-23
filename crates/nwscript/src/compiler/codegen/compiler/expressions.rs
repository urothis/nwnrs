use super::*;

impl FunctionEmitter<'_, '_> {
    pub(super) fn emit_expr(&mut self, expr: &HirExpr) -> Result<(), CodegenError> {
        emit_expr_common(
            self.compiler,
            &mut self.temp_bytes,
            Some(&self.layout),
            expr,
        )
    }

    pub(super) fn emit_store_local(
        &mut self,
        local: HirLocalId,
        span: crate::Span,
    ) -> Result<(), CodegenError> {
        let layout = self.layout.locals.get(&local).ok_or_else(|| {
            CodegenError::new(Some(span), format!("unknown local slot {local:?}"))
        })?;
        let offset = usize_to_i32(layout.offset, "local slot offset")?
            - usize_to_i32(self.current_stack_bytes(), "current stack bytes")?;
        self.compiler.assembler.push(NcsInstruction {
            opcode:  NcsOpcode::Assignment,
            auxcode: NcsAuxCode::TypeVoid,
            extra:   assignment_extra(offset, layout.size)?,
        });
        Ok(())
    }

    pub(super) fn emit_branch_zero(&mut self, target: LabelId) -> Result<(), CodegenError> {
        if self.temp_bytes < 4 {
            return Err(CodegenError::new(
                None,
                "branch expected an integer condition on the stack",
            ));
        }
        self.temp_bytes -= 4;
        self.compiler.assembler.push_jump(NcsOpcode::Jz, target);
        Ok(())
    }

    pub(super) fn emit_copy_top_value(&mut self, size: usize) -> Result<(), CodegenError> {
        self.compiler.assembler.push(NcsInstruction {
            opcode:  NcsOpcode::RunstackCopy,
            auxcode: NcsAuxCode::TypeVoid,
            extra:   assignment_extra(-usize_to_i32(size, "copy size")?, size)?,
        });
        self.temp_bytes += size;
        Ok(())
    }

    pub(super) fn emit_binary(
        &mut self,
        op: BinaryOp,
        left: &SemanticType,
        right: &SemanticType,
        span: Option<crate::Span>,
    ) -> Result<(), CodegenError> {
        let opcode = opcode_for_binary(op);
        let auxcode = aux_for_binary(left, right, self.compiler.langspec)?;
        let left_size = size_of_type(left, &self.compiler.structs)?;
        let right_size = size_of_type(right, &self.compiler.structs)?;
        let result_size = size_of_binary_result(op, left, right, &self.compiler.structs)?;
        if self.temp_bytes < left_size + right_size {
            return Err(CodegenError::new(
                span,
                "binary operation expected both operands on the stack",
            ));
        }
        self.temp_bytes -= left_size + right_size;
        self.temp_bytes += result_size;
        let extra = if auxcode == NcsAuxCode::TypeTypeStructStruct
            && matches!(opcode, NcsOpcode::Equal | NcsOpcode::NotEqual)
        {
            usize_to_u16(left_size, "struct equality size")?
                .to_be_bytes()
                .to_vec()
        } else {
            Vec::new()
        };
        self.compiler.assembler.push(NcsInstruction {
            opcode,
            auxcode,
            extra,
        });
        Ok(())
    }

    pub(super) fn emit_pop_type(&mut self, ty: &SemanticType) -> Result<(), CodegenError> {
        let size = size_of_type(ty, &self.compiler.structs)?;
        self.emit_pop_bytes(size)?;
        Ok(())
    }

    pub(super) fn emit_pop_bytes(&mut self, size: usize) -> Result<(), CodegenError> {
        if size > 0 {
            self.temp_bytes = self.temp_bytes.saturating_sub(size);
            self.compiler.assembler.push(NcsInstruction {
                opcode:  NcsOpcode::ModifyStackPointer,
                auxcode: NcsAuxCode::None,
                extra:   (-usize_to_i32(size, "stack pop size")?)
                    .to_be_bytes()
                    .to_vec(),
            });
        }
        Ok(())
    }

    pub(super) fn emit_return_cleanup(&mut self) -> Result<(), CodegenError> {
        // A return statement removes live locals and expression temporaries,
        // then branches to the shared exit that removes parameters.
        let cleanup = self.layout.active_locals_size + self.temp_bytes;
        self.emit_cleanup_bytes(cleanup)
    }

    pub(super) fn emit_parameter_cleanup(&mut self) -> Result<(), CodegenError> {
        self.emit_cleanup_bytes(self.layout.parameter_size)
    }

    pub(super) fn emit_cleanup_bytes(&mut self, cleanup: usize) -> Result<(), CodegenError> {
        if cleanup > 0 {
            self.compiler.assembler.push(NcsInstruction {
                opcode:  NcsOpcode::ModifyStackPointer,
                auxcode: NcsAuxCode::None,
                extra:   (-usize_to_i32(cleanup, "stack cleanup size")?)
                    .to_be_bytes()
                    .to_vec(),
            });
        }
        Ok(())
    }

    pub(super) fn current_stack_bytes(&self) -> usize {
        function_frame_bytes(&self.layout) + self.temp_bytes
    }
}
