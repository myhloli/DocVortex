//! RTF 表头可以位于单元格内容之前或之后，整行闭合时才固定单元格数量。
use super::*;
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Merge {
    #[default]
    None,
    Start,
    Continue,
}
#[derive(Default, Clone, Copy)]
pub struct CellDef {
    pub h: Merge,
    pub v: Merge,
    pub edge: Option<i32>,
}
pub struct Cell {
    pub blocks: Vec<Block>,
    pub def: CellDef,
}
#[derive(Default)]
pub struct Row {
    pub cells: Vec<Cell>,
    pub header: bool,
}
#[derive(Default)]
pub struct Builder {
    rows: Vec<Row>,
    defs: Vec<CellDef>,
    pub row: Row,
    pub pending: CellDef,
    blocks: Vec<Block>,
    open: bool,
    total: usize,
}
impl Builder {
    /// 单行计费取声明列数与实际单元格数量的较大值。
    fn check(&self, n: usize) -> Result<()> {
        let max = limit("rtf.parser.MAX_RTF_TABLE_CELLS", 100000)
            .min(limit("rtf.parser.MAX_GRID_SLOTS", MAX_GRID_SLOTS));
        if self.total + n > max {
            return Err(over(format!("RTF table exceeds max_grid_slots={max}")));
        }
        Ok(())
    }
    /// 重复的行头允许重新定义已写入内容的单元格。
    pub fn start(&mut self) -> Result<()> {
        if self.open {
            if !self.row.cells.is_empty() || !self.blocks.is_empty() {
                self.defs.clear();
                return Ok(());
            }
            self.end()?
        }
        self.defs.clear();
        self.row = Row::default();
        self.pending = CellDef::default();
        self.open = true;
        Ok(())
    }
    /// cellx 固定合并属性，并回填先出现的单元格。
    pub fn define(&mut self, edge: Option<i32>) -> Result<()> {
        if !self.open {
            self.start()?
        }
        self.check((self.defs.len() + 1).max(self.row.cells.len()))?;
        let mut def = std::mem::take(&mut self.pending);
        def.edge = edge;
        if let Some(c) = self.row.cells.get_mut(self.defs.len()) {
            c.def = def
        }
        self.defs.push(def);
        Ok(())
    }
    /// 缺失行起始标记时仍可容纳段落和嵌套表。
    pub fn push(&mut self, block: Block) -> Result<()> {
        if !self.open {
            self.start()?
        }
        self.blocks.push(block);
        Ok(())
    }
    /// 空单元格仍然参与列定位，不吞掉后续合并标记。
    pub fn cell(&mut self) -> Result<()> {
        if !self.open {
            self.start()?
        }
        self.check(self.defs.len().max(self.row.cells.len() + 1))?;
        let def = self
            .defs
            .get(self.row.cells.len())
            .copied()
            .unwrap_or_default();
        self.row.cells.push(Cell {
            blocks: std::mem::take(&mut self.blocks),
            def,
        });
        Ok(())
    }
    /// 末尾缺失的单元格按行头声明补足。
    pub fn end(&mut self) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        if !self.blocks.is_empty() {
            self.cell()?
        }
        let n = self.row.cells.len().max(self.defs.len());
        self.check(n)?;
        while self.row.cells.len() < n {
            self.cell()?
        }
        if n != 0 {
            self.rows.push(std::mem::take(&mut self.row));
            self.total += n
        }
        self.defs.clear();
        self.open = false;
        Ok(())
    }
    /// 没有有效行时不输出空表格块。
    pub fn finish(mut self) -> Result<Option<Block>> {
        self.end()?;
        Ok((!self.rows.is_empty()).then_some(Block::Table(self.rows)))
    }
}
