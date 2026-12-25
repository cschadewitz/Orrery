//! Reading, checking, previewing, saving and publishing prompt templates.

use std::rc::Rc;

use orrery_base::Result;
use orrery_protocol::generated::templates::Identity;
use orrery_protocol::{
    ConfigApplyResult, TemplateAssignmentParams, TemplateAssignmentResult, TemplateCatalog, TemplateCreateParams,
    TemplateCreateResult, TemplateDeleteParams, TemplateDeleteResult, TemplateHistoryResult, TemplatePreview,
    TemplatePreviewParams, TemplatePublicationParams, TemplateRenameParams, TemplateRenameResult, TemplateSaveResult,
    TemplateSourceCandidate, TemplateSourceReview, TemplateVariantParams, TemplateVariantResult,
};

use crate::{Check, ConfigHost};

pub struct TemplateAuthoringOptions {
    pub base_dir: String,
    pub host: Rc<dyn ConfigHost>,
}

pub struct TemplateAuthoringService {
    #[expect(dead_code, reason = "the bodies come next")]
    options: TemplateAuthoringOptions,
}

impl TemplateAuthoringService {
    pub fn new(options: TemplateAuthoringOptions) -> Self {
        Self { options }
    }

    pub async fn read(&self, _target: Identity, _authorize: Check) -> Result<TemplateCatalog> {
        todo!("CONFIG: templates.get")
    }

    pub async fn validate(
        &self,
        _candidate: TemplateSourceCandidate,
        _authorize: Check,
    ) -> Result<TemplateSourceReview> {
        todo!("CONFIG: templates.validate")
    }

    pub async fn preview(&self, _params: TemplatePreviewParams, _authorize: Check) -> Result<TemplatePreview> {
        todo!("CONFIG: templates.preview")
    }

    pub async fn variant(&self, _params: TemplateVariantParams, _authorize: Check) -> Result<TemplateVariantResult> {
        todo!("CONFIG: templates.variant")
    }

    pub async fn create(&self, _params: TemplateCreateParams, _authorize: Check) -> Result<TemplateCreateResult> {
        todo!("CONFIG: templates.create")
    }

    pub async fn save(
        &self,
        _candidate: TemplateSourceCandidate,
        _candidate_revision: String,
        _authorize: Check,
    ) -> Result<TemplateSaveResult> {
        todo!("CONFIG: templates.save")
    }

    pub async fn remove(&self, _params: TemplateDeleteParams, _authorize: Check) -> Result<TemplateDeleteResult> {
        todo!("CONFIG: templates.delete")
    }

    pub async fn rename(&self, _params: TemplateRenameParams, _authorize: Check) -> Result<TemplateRenameResult> {
        todo!("CONFIG: templates.rename")
    }

    pub async fn publish(&self, _params: TemplatePublicationParams, _authorize: Check) -> Result<ConfigApplyResult> {
        todo!("CONFIG: templates.publish")
    }

    pub async fn assign(
        &self,
        _params: TemplateAssignmentParams,
        _authorize: Check,
    ) -> Result<TemplateAssignmentResult> {
        todo!("CONFIG: templates.assign")
    }

    pub async fn history(&self, _key: String, _target: Identity, _authorize: Check) -> Result<TemplateHistoryResult> {
        todo!("CONFIG: templates.history")
    }
}
