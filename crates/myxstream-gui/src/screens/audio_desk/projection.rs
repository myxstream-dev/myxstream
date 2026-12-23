//! Audio Desk view model and its borrowed matrix rows.

use std::sync::LazyLock;

use myxstream_core::skin::IconSet;
use myxstream_ipc::dto::audio::target::LevelSource;
use myxstream_widgets::audio::{
    ChannelIconSpec, FaderValue, MatrixCellValue, MatrixInput, MatrixOutput,
};

use super::{AudioDesk, LevelTarget, level_maximum};
use crate::app::RootCtx;
use crate::vm::audio::{self, AudioDeskVm};

#[derive(Debug)]
struct MatrixCells<'a>(Vec<Vec<MatrixCellValue<'a>>>);

self_cell::self_cell!(
    struct MatrixRows {
        owner: AudioDeskVm,

        #[covariant]
        dependent: MatrixCells,
    }

    impl {Debug}
);

#[derive(Debug)]
pub(super) struct MatrixAdapter<'a> {
    pub(super) inputs: Vec<MatrixInput<'a>>,
    pub(super) outputs: Vec<MatrixOutput<'a>>,
}

self_cell::self_cell!(
    /// The projection with `XMatrix`'s borrowed adapter rows.
    struct MatrixImage {
        owner: MatrixRows,

        #[covariant]
        dependent: MatrixAdapter,
    }

    impl {Debug}
);

/// The owned projection, empty until the desk builds its first image.
#[derive(Debug, Default)]
pub(super) struct MatrixProjection(Option<MatrixImage>);

impl MatrixProjection {
    pub(super) fn borrow_dependent(&self) -> &MatrixAdapter<'_> {
        static EMPTY: MatrixAdapter<'static> = MatrixAdapter {
            inputs: Vec::new(),
            outputs: Vec::new(),
        };
        self.0
            .as_ref()
            .map_or(&EMPTY, MatrixImage::borrow_dependent)
    }
}

impl AudioDesk {
    /// The projection the desk draws (pending values applied).
    pub(super) fn vm(&self) -> &AudioDeskVm {
        static EMPTY: LazyLock<AudioDeskVm> = LazyLock::new(AudioDeskVm::default);
        self.matrix
            .0
            .as_ref()
            .map_or_else(|| &*EMPTY, |image| image.borrow_owner().borrow_owner())
    }

    // ---- projection ---------------------------------------------------

    /// Re-projects the mirror (a model change or a gesture) with the
    /// pending level and mutes over it.
    pub(super) fn rebuild(&mut self, ctx: &mut RootCtx<'_>) {
        self.ui.connected = ctx.audio_connected();
        let mut vm = audio::project(ctx.audio().model(), &self.ui);
        self.apply_pending(&mut vm);
        self.matrix = matrix_projection(vm);
    }

    /// The pending level (`resolveLevel`) and mutes (`muteOf`) over a
    /// projection; a pending mute draws its meter at 0.
    fn apply_pending(&self, vm: &mut AudioDeskVm) {
        if let Some(target) = self.echo.key()
            && let Some(level) = self.echo.resolve(target)
        {
            apply_pending_level(vm, target, level);
        }
        for (target, pending) in &self.pending_mutes {
            apply_pending_mute(vm, target, pending.value);
        }
    }

    /// Refreshes the meter and Scope fields of the current view model.
    pub(super) fn reapply_meters(&mut self) {
        self.update_projection(audio::apply_meters);
    }

    /// Removes presented slices for sends that left the Scope selection.
    pub(crate) fn select_scope(&mut self, sources: &[LevelSource]) {
        let before = self.ui.scope.len();
        self.ui.scope.retain(|source, _| sources.contains(source));
        if self.ui.scope.len() != before {
            self.update_projection(|vm, ui| {
                for input in &mut vm.inputs {
                    for cell in &mut input.cells {
                        cell.refresh_scope(ui);
                    }
                }
            });
        }
    }

    fn update_projection(&mut self, update: impl FnOnce(&mut AudioDeskVm, &audio::UiState)) {
        let Some(image) = self.matrix.0.take() else {
            return;
        };
        let mut vm = image.into_owner().into_owner();
        update(&mut vm, &self.ui);
        self.matrix = matrix_projection(vm);
    }
}

pub(super) fn matrix_projection(vm: AudioDeskVm) -> MatrixProjection {
    let rows = MatrixRows::new(vm, |vm| {
        MatrixCells(
            vm.inputs
                .iter()
                .map(|input| {
                    input
                        .cells
                        .iter()
                        .map(|cell| MatrixCellValue {
                            routed: cell.routed,
                            note: &cell.note,
                            fader: FaderValue {
                                level: cell.level,
                                meter: cell.meter,
                                lid_meter: cell.matrix_meter,
                                muted: cell.muted,
                            },
                            scope: cell.scope,
                        })
                        .collect()
                })
                .collect(),
        )
    });
    let image = MatrixImage::new(rows, |rows| {
        let vm = rows.borrow_owner();
        let cells = rows.borrow_dependent();
        let inputs = vm
            .inputs
            .iter()
            .zip(&cells.0)
            .map(|(input, cells)| MatrixInput {
                name: &input.name,
                icon: ChannelIconSpec {
                    set: IconSet::Channel,
                    icon: &input.icon,
                    role: &input.colour,
                    letter: &input.letter,
                },
                apps: &input.apps,
                effects: &input.effects,
                deck: &input.deck,
                colour: &input.colour,
                fader: FaderValue {
                    level: input.level,
                    meter: input.meter,
                    lid_meter: input.matrix_meter,
                    muted: input.muted,
                },
                cells,
            })
            .collect();
        let outputs = vm
            .outputs
            .iter()
            .map(|output| MatrixOutput {
                name: &output.name,
                icon: ChannelIconSpec {
                    set: IconSet::Device,
                    icon: &output.icon,
                    role: &output.icon_colour,
                    letter: &output.letter,
                },
                kind: output.kind,
                device: &output.device,
                fader: FaderValue {
                    level: output.level,
                    meter: output.meter,
                    lid_meter: output.matrix_meter,
                    muted: output.muted,
                },
            })
            .collect();
        MatrixAdapter { inputs, outputs }
    });
    MatrixProjection(Some(image))
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "pending levels originated as bounded f32 percentages"
)]
fn apply_pending_level(vm: &mut AudioDeskVm, target: &LevelTarget, level: f64) {
    let level = level.clamp(0.0, f64::from(level_maximum(target))) as f32;
    match target {
        LevelTarget::Input(id) => {
            if let Some(row) = vm.inputs.iter_mut().find(|row| row.id == *id) {
                row.level = level;
            }
        }
        LevelTarget::Output(id) => {
            if let Some(row) = vm.outputs.iter_mut().find(|row| row.id == *id) {
                row.level = level;
            }
        }
        LevelTarget::Cell { input, output } => {
            if let Some(cell) = vm
                .inputs
                .iter_mut()
                .find(|row| row.id == *input)
                .and_then(|row| row.cells.iter_mut().find(|cell| cell.output_id == *output))
            {
                cell.level = level;
            }
        }
    }
}

fn apply_pending_mute(vm: &mut AudioDeskVm, target: &LevelTarget, muted: bool) {
    let meter = |meter: &mut myxstream_widgets::audio::MeterPacket| {
        if muted {
            *meter = meter.muted();
        }
    };
    match target {
        LevelTarget::Input(id) => {
            if let Some(row) = vm.inputs.iter_mut().find(|row| row.id == *id) {
                row.muted = muted;
                meter(&mut row.meter);
            }
        }
        LevelTarget::Output(id) => {
            if let Some(row) = vm.outputs.iter_mut().find(|row| row.id == *id) {
                row.muted = muted;
                meter(&mut row.meter);
            }
        }
        LevelTarget::Cell { input, output } => {
            if let Some(cell) = vm
                .inputs
                .iter_mut()
                .find(|row| row.id == *input)
                .and_then(|row| row.cells.iter_mut().find(|cell| cell.output_id == *output))
            {
                cell.muted = muted;
                meter(&mut cell.meter);
            }
        }
    }
}
