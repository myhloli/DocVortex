//! 持有图片及旁文件的不可变字节。所有路径均相对目标目录。
mod payload;
use docvortex_schema::{Result, invalid, validate_image_sidecar_path};
use indexmap::IndexMap;
pub use payload::*;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug, Clone)]
struct Asset {
    bytes: Arc<[u8]>,
    digest: [u8; 32],
}

#[derive(Debug, Default, Clone)]
struct Index {
    files: IndexMap<String, Asset>,
    content: HashMap<[u8; 32], Arc<[u8]>>,
}

#[derive(Debug, Default, Clone)]
pub struct AssetStore {
    index: Arc<Index>,
}

impl AssetStore {
    /// 建立空素材集合。
    pub fn new() -> Self {
        Self::default()
    }
    /// 从宿主输入建立独立索引，同名不同内容会报错。
    pub fn from_files<P: AsRef<str>, B: Into<Arc<[u8]>>>(
        files: impl IntoIterator<Item = (P, B)>,
    ) -> Result<Self> {
        let mut store = Self::new();
        for (path, bytes) in files {
            store.add(path.as_ref(), bytes)?;
        }
        Ok(store)
    }
    /// 保持首次登记顺序，按摘要复用已有内容的存储。只有写入时才复制共享索引。
    pub fn add(&mut self, path: &str, bytes: impl Into<Arc<[u8]>>) -> Result<()> {
        let path = validate_image_sidecar_path(path)?;
        let data = bytes.into();
        let digest = Sha256::digest(&data).into();
        self.register(path, data, digest)
    }
    /// 由实际图片字节生成模型文件名，并复用同一次计算的内容摘要。
    pub fn add_model_image(&mut self, data: Vec<u8>, extension: &str) -> Result<String> {
        let digest = Sha256::digest(&data).into();
        let path =
            validate_image_sidecar_path(&format!("images/{}.{extension}", hex::encode(digest)))?;
        self.register(path.clone(), data.into(), digest)?;
        Ok(path)
    }
    /// 摘要只允许由集合内部计算，避免外部清单绕过完整性检查。
    fn register(&mut self, path: String, data: Arc<[u8]>, digest: [u8; 32]) -> Result<()> {
        if let Some(existing) = self.index.files.get(&path) {
            if existing.bytes != data {
                return Err(invalid(format!("Conflicting asset payload: {path}")));
            }
            return Ok(());
        }
        let index = Arc::make_mut(&mut self.index);
        let bytes = index.content.entry(digest).or_insert(data).clone();
        index.files.insert(path, Asset { bytes, digest });
        Ok(())
    }
    /// 将新的逻辑路径绑定到已校验的内容，不接受外部提供的摘要或覆盖现有路径。
    pub fn add_alias(&mut self, path: &str, source: &str) -> Result<()> {
        let path = validate_image_sidecar_path(path)?;
        let asset = self
            .index
            .files
            .get(&validate_image_sidecar_path(source)?)
            .ok_or_else(|| invalid(format!("Missing materialized asset: {source}")))?
            .clone();
        if self.index.files.contains_key(&path) {
            return Err(invalid(format!("Duplicate asset path: {path}")));
        }
        Arc::make_mut(&mut self.index).files.insert(path, asset);
        Ok(())
    }
    /// 按原始登记顺序选取旁文件，完整集合直接共享索引，子集只复制路径和引用。
    pub fn select(&self, mut keep: impl FnMut(&str) -> bool) -> Self {
        let selected = self
            .index
            .files
            .iter()
            .filter(|(path, _)| keep(path))
            .collect::<Vec<_>>();
        if selected.len() == self.len() {
            return self.clone();
        }
        let mut index = Index::default();
        for (path, asset) in selected {
            index
                .content
                .entry(asset.digest)
                .or_insert_with(|| asset.bytes.clone());
            index.files.insert(path.clone(), asset.clone());
        }
        Self {
            index: Arc::new(index),
        }
    }
    /// 遍历由本集合从实际字节计算的摘要，供清单序列化和内容判重。
    pub fn entries(&self) -> impl ExactSizeIterator<Item = (&str, &[u8], &[u8; 32])> {
        self.index
            .files
            .iter()
            .map(|(k, v)| (k.as_str(), v.bytes.as_ref(), &v.digest))
    }
    /// 只读已登记的素材，不访问宿主文件和网络。
    pub fn get(&self, path: &str) -> Result<Option<&[u8]>> {
        let path = validate_image_sidecar_path(path)?;
        Ok(self.index.files.get(&path).map(|v| v.bytes.as_ref()))
    }
    /// 取得已登记素材的实际摘要，不从清单或调用方读取摘要。
    pub fn digest(&self, path: &str) -> Result<Option<[u8; 32]>> {
        Ok(self
            .index
            .files
            .get(&validate_image_sidecar_path(path)?)
            .map(|v| v.digest))
    }
    /// 严格取得已登记的字节，区分路径不安全及引用缺失。
    pub fn require(&self, path: &str) -> Result<&[u8]> {
        self.get(path)?
            .ok_or_else(|| invalid(format!("Missing materialized asset: {path}")))
    }
    /// 获取可延长到当前借用以外的只读字节。
    pub fn shared(&self, path: &str) -> Result<Option<Arc<[u8]>>> {
        Ok(self
            .index
            .files
            .get(&validate_image_sidecar_path(path)?)
            .map(|v| v.bytes.clone()))
    }
    /// 路径数量包含共享同一字节流的别名。
    pub fn len(&self) -> usize {
        self.index.files.len()
    }
    /// 返回是否没有素材。
    pub fn is_empty(&self) -> bool {
        self.index.files.is_empty()
    }
    /// 按原始登记顺序借用素材。
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &[u8])> {
        self.entries().map(|(path, data, _)| (path, data))
    }
    /// 按原始登记顺序遍历规范化路径。
    pub fn paths(&self) -> impl ExactSizeIterator<Item = &str> {
        self.index.files.keys().map(String::as_str)
    }
}
mod materialize;
pub use materialize::*;
