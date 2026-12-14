using Ryujinx.Graphics.Shader.IntermediateRepresentation;

namespace Ryujinx.Graphics.Shader.Translation
{
    readonly ref struct TransformContext
    {
        public readonly HelperFunctionManager Hfm;
        public readonly BasicBlock[] Blocks;
        public readonly ShaderDefinitions Definitions;
        public readonly ResourceManager ResourceManager;
        public readonly IGpuAccessor GpuAccessor;
        public readonly TargetApi TargetApi;
        public readonly TargetLanguage TargetLanguage;
        public readonly ShaderStage Stage;
        public readonly bool Ampere;   // nxnative: the code is Ampere (NVN2) machine code (TranslationFlags.Ampere)
        // PEANUTS: the module is for the Metal host (an Apple job: it carries the Metal bounds flags, which Android jobs never do; dmsh_xlate Program.cs). Only there must an
        // image atomic have a statically resolved image handle (BindlessElimination)
        public readonly bool MetalHost;
        public readonly ref FeatureFlags UsedFeatures;

        public TransformContext(
            HelperFunctionManager hfm,
            BasicBlock[] blocks,
            ShaderDefinitions definitions,
            ResourceManager resourceManager,
            IGpuAccessor gpuAccessor,
            TargetApi targetApi,
            TargetLanguage targetLanguage,
            ShaderStage stage,
            bool ampere,
            ref FeatureFlags usedFeatures,
            bool metalHost = true) // PEANUTS
        {
            Hfm = hfm;
            Blocks = blocks;
            Definitions = definitions;
            ResourceManager = resourceManager;
            GpuAccessor = gpuAccessor;
            TargetApi = targetApi;
            TargetLanguage = targetLanguage;
            Stage = stage;
            Ampere = ampere;
            MetalHost = metalHost; // PEANUTS
            UsedFeatures = ref usedFeatures;
        }
    }
}
