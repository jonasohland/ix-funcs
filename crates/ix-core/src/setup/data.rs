use std::sync::Arc;

use ix_proto::{InvalidField, ToNative};
use prost::{Message, Name};

use super::{Setup, error};
use crate::{
    Raw, Result,
    assets::{Asset, AssetDefinition, AssetId, AssetKind, Need},
    tables::{Table, TableDefinition, TableId},
    video::Location,
};

pub(super) struct Declared<Definition> {
    pub definition: Arc<Definition>,
    pub used: bool,
}

impl<Definition> Declared<Definition> {
    fn new(definition: Definition) -> Self {
        Self { definition: Arc::new(definition), used: false }
    }
}

impl<Params> Setup<Params> {
    /// `Row` is the message of a row. Each of its fields needs a default, which the row has until the
    /// control plane sends it. `check` checks rules that depend on several fields of a row or on the
    /// config, and its paths start in the row. Several loops can use the same table.
    pub fn table<Row>(
        &mut self,
        name: &str,
        row_count: u32,
        check: impl Fn(&Row::Native) -> Result<(), InvalidField> + Send + Sync + 'static,
    ) -> Result<Table<Row::Native>>
    where
        Row: Message + Default + ToNative<Native: 'static>,
    {
        if self.tables.iter().any(|table| table.definition.name == name) {
            return error(format!("there are two tables {name}"));
        }
        self.tables.push(Declared::new(TableDefinition::new::<Row>(name, row_count, check)?));
        Ok(Table::new(TableId(self.tables.len() - 1)))
    }

    /// A slot for raw data, which the message `Info` describes. `size` returns the number of bytes that
    /// the data must have for a description, or an error whose path starts in the description. Slots on the
    /// GPU are not implemented.
    pub fn asset<Info>(
        &mut self,
        name: &str,
        location: Location,
        max_size: usize,
        need: Need,
        size: impl Fn(&Info::Native) -> Result<u64, InvalidField> + Send + Sync + 'static,
    ) -> Result<Asset<Raw<Info::Native>>>
    where
        Info: Name + Default + ToNative<Native: Send + 'static>,
    {
        self.add_asset(name, max_size, need, AssetKind::raw::<Info>(location, size)?)
    }

    /// A slot for objects that `load` creates from the data. `load` is called on another thread than the
    /// loop, so it can take a long time and allocate memory. A processor in C++ does not get the object, see
    /// `asset_converted`.
    pub fn asset_object<T: Send + 'static>(
        &mut self,
        name: &str,
        max_size: usize,
        need: Need,
        load: impl Fn(&[u8]) -> Result<T, InvalidField> + Send + Sync + 'static,
    ) -> Result<Asset<T>> {
        self.add_asset(name, max_size, need, AssetKind::object(load))
    }

    /// A slot for data that `load` converts for a processor in C++, for example a font to a glyph atlas.
    /// `Info` is a generated C struct, which describes the converted data. The processor declares the slot
    /// like one for raw data. `max_size` is the limit for the data from the control plane, so `load` must
    /// limit the size of its result. It is called on the same thread as for `asset_object`.
    pub fn asset_converted<Info: Copy + Send + 'static>(
        &mut self,
        name: &str,
        max_size: usize,
        need: Need,
        load: impl Fn(&[u8]) -> Result<Raw<Info>, InvalidField> + Send + Sync + 'static,
    ) -> Result<Asset<Raw<Info>>> {
        self.add_asset(name, max_size, need, AssetKind::converted(load))
    }

    /// A slot for encoded messages of the type `M`, which are converted to the C struct. `check` checks
    /// rules that depend on several fields or on the config, and its paths start in the message.
    pub fn asset_message<M>(
        &mut self,
        name: &str,
        max_size: usize,
        need: Need,
        check: impl Fn(&M::Native) -> Result<(), InvalidField> + Send + Sync + 'static,
    ) -> Result<Asset<M::Native>>
    where
        M: Message + Default + ToNative<Native: Send + 'static>,
    {
        self.add_asset(name, max_size, need, AssetKind::message::<M>(check))
    }

    fn add_asset<T: 'static>(
        &mut self,
        name: &str,
        max_size: usize,
        need: Need,
        kind: AssetKind<T>,
    ) -> Result<Asset<T>> {
        if self.assets.iter().any(|asset| asset.definition.name == name) {
            return error(format!("there are two asset slots {name}"));
        }
        self.assets.push(Declared::new(AssetDefinition::new(name, max_size, need, kind)?));
        Ok(Asset::new(AssetId(self.assets.len() - 1)))
    }

    pub(super) fn use_tables(&mut self, ids: &[TableId]) -> Result<Vec<(TableId, Arc<TableDefinition>)>> {
        let mut definitions = Vec::with_capacity(ids.len());
        for (position, &id) in ids.iter().enumerate() {
            let Declared { definition, used } = &mut self.tables[id.0];
            if ids[..position].contains(&id) {
                return error(format!("the loop has the table {} twice", definition.name));
            }
            *used = true;
            definitions.push((id, definition.clone()));
        }
        Ok(definitions)
    }

    pub(super) fn use_assets(&mut self, ids: &[AssetId]) -> Result<Vec<(AssetId, Arc<AssetDefinition>)>> {
        let mut definitions = Vec::with_capacity(ids.len());
        for &id in ids {
            let Declared { definition, used } = &mut self.assets[id.0];
            if std::mem::replace(used, true) {
                return error(format!("the asset slot {} is used twice", definition.name));
            }
            definitions.push((id, definition.clone()));
        }
        Ok(definitions)
    }
}
