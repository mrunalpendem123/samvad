import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { SettingContainer } from "../ui/SettingContainer";
import { Input } from "../ui/Input";
import { useSettings } from "../../hooks/useSettings";

interface SmallestApiKeyProps {
  descriptionMode?: "tooltip" | "inline";
  grouped?: boolean;
  disabled?: boolean;
}

export const SmallestApiKey: React.FC<SmallestApiKeyProps> = ({
  descriptionMode = "tooltip",
  grouped = false,
  disabled = false,
}) => {
  const { t } = useTranslation();
  const { getSetting, updateSetting, isUpdating } = useSettings();
  const savedApiKey = getSetting("smallest_api_key") ?? "";
  const [value, setValue] = useState(savedApiKey);

  useEffect(() => {
    setValue(savedApiKey);
  }, [savedApiKey]);

  const persist = async () => {
    const trimmed = value.trim();
    if (trimmed === savedApiKey) return;

    try {
      await updateSetting("smallest_api_key", trimmed);
    } catch (error) {
      console.error("Failed to update Smallest API key:", error);
      toast.error(
        t("settings.general.smallestApiKey.errors.save", {
          defaultValue: "Failed to save Smallest API key",
        }),
      );
    }
  };

  return (
    <SettingContainer
      title={t("settings.general.smallestApiKey.title", "Smallest API Key")}
      description={t(
        "settings.general.smallestApiKey.description",
        "Required for Online mode (Smallest Waves). You can also set SMALLEST_API_KEY.",
      )}
      descriptionMode={descriptionMode}
      grouped={grouped}
      layout="horizontal"
      disabled={disabled}
    >
      <Input
        type="password"
        value={value}
        onChange={(e) => setValue(e.target.value)}
        onBlur={persist}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            e.preventDefault();
            void persist();
          }
        }}
        placeholder={t(
          "settings.general.smallestApiKey.placeholder",
          "Paste your Smallest API key",
        )}
        disabled={disabled || isUpdating("smallest_api_key")}
        autoComplete="off"
        spellCheck={false}
        className="min-w-[220px]"
      />
    </SettingContainer>
  );
};
