import React from "react";
import { useTranslation } from "react-i18next";
import { MicrophoneSelector } from "../MicrophoneSelector";
import { LanguageSelector } from "../LanguageSelector";
import { ShortcutInput } from "../ShortcutInput";
import { SettingsGroup } from "../../ui/SettingsGroup";
import { SettingContainer } from "../../ui/SettingContainer";
import { Button } from "../../ui/Button";
import { OutputDeviceSelector } from "../OutputDeviceSelector";
import { PushToTalk } from "../PushToTalk";
import { AudioFeedback } from "../AudioFeedback";
import { useSettings } from "../../../hooks/useSettings";
import { useModelStore } from "../../../stores/modelStore";
import { VolumeSlider } from "../VolumeSlider";
import { MuteWhileRecording } from "../MuteWhileRecording";
import { TranslateToEnglish } from "../TranslateToEnglish";
import { SarvamApiKey } from "../SarvamApiKey";
import { SmallestApiKey } from "../SmallestApiKey";
import { PostProcessingToggle } from "../PostProcessingToggle";
import { PostProcessingSettingsApi } from "../PostProcessingSettingsApi";
import { PostProcessingSettingsPrompts } from "../PostProcessingSettingsPrompts";
import { commands } from "@/bindings";

export const GeneralSettings: React.FC = () => {
  const { t } = useTranslation();
  const { audioFeedbackEnabled, getSetting } = useSettings();
  const { currentModel, getModelInfo } = useModelStore();
  const currentModelInfo = getModelInfo(currentModel);
  const showLanguageSelector = currentModelInfo?.engine_type === "Whisper";
  const sarvamApiKey = (getSetting("sarvam_api_key") ?? "").trim();
  const smallestApiKey = (getSetting("smallest_api_key") ?? "").trim();
  const showSarvamApiKey =
    currentModelInfo?.engine_type === "Sarvam" || sarvamApiKey.length === 0;
  const showSmallestApiKey =
    currentModelInfo?.engine_type === "SmallestPulse" ||
    smallestApiKey.length === 0;
  return (
    <div className="max-w-3xl w-full mx-auto space-y-6">
      <SettingsGroup title={t("settings.general.title")}>
        <ShortcutInput shortcutId="transcribe" grouped={true} />
        {showSarvamApiKey && (
          <SarvamApiKey descriptionMode="tooltip" grouped={true} />
        )}
        {showSmallestApiKey && (
          <SmallestApiKey descriptionMode="tooltip" grouped={true} />
        )}
        {showLanguageSelector && (
          <LanguageSelector descriptionMode="tooltip" grouped={true} />
        )}
        {showLanguageSelector && (
          <TranslateToEnglish descriptionMode="tooltip" grouped={true} />
        )}
        <PushToTalk descriptionMode="tooltip" grouped={true} />
      </SettingsGroup>
      <SettingsGroup title={t("settings.sound.title")}>
        <MicrophoneSelector descriptionMode="tooltip" grouped={true} />
        <MuteWhileRecording descriptionMode="tooltip" grouped={true} />
        <AudioFeedback descriptionMode="tooltip" grouped={true} />
        <OutputDeviceSelector
          descriptionMode="tooltip"
          grouped={true}
          disabled={!audioFeedbackEnabled}
        />
        <VolumeSlider disabled={!audioFeedbackEnabled} />
      </SettingsGroup>

      <SettingsGroup title={t("settings.postProcessing.title")}>
        <PostProcessingToggle descriptionMode="tooltip" grouped={true} />
        <PostProcessingSettingsApi />
        <PostProcessingSettingsPrompts />
        <SettingContainer
          title="Test Enhance Overlay"
          description="Show the enhance popup near your cursor."
          descriptionMode="tooltip"
          layout="horizontal"
          grouped={true}
        >
          <Button
            onClick={() => {
              void commands.showEnhanceOverlayPreview();
            }}
            variant="secondary"
            size="md"
          >
            Show Test Popup
          </Button>
        </SettingContainer>
      </SettingsGroup>
    </div>
  );
};
