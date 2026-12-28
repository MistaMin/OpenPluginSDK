// SPDX-License-Identifier: MIT
// An AAX_ICollection that records what the shell describes, for the describe and
// buses proofs. Test code only.
#pragma once
#include "AAX_Errors.h"
#include "AAX_ICollection.h"
#include "AAX_IComponentDescriptor.h"
#include "AAX_IEffectDescriptor.h"
#include "AAX_IPropertyMap.h"
#include <map>
#include <memory>
#include <string>
#include <utility>
#include <vector>

struct Props final : AAX_IPropertyMap {
    std::map<int, int> values;
    AAX_CBoolean GetProperty(AAX_EProperty p, AAX_CPropertyValue* out) const override {
        const auto it = values.find(p);
        if (it == values.end()) return false;
        *out = it->second;
        return true;
    }
    AAX_CBoolean GetPointerProperty(AAX_EProperty, const void**) const override { return false; }
    AAX_Result AddProperty(AAX_EProperty p, AAX_CPropertyValue v) override { values[p] = v; return AAX_SUCCESS; }
    AAX_Result AddPointerProperty(AAX_EProperty, const void*) override { return AAX_SUCCESS; }
    AAX_Result AddPointerProperty(AAX_EProperty, const char*) override { return AAX_SUCCESS; }
    AAX_Result RemoveProperty(AAX_EProperty p) override { values.erase(p); return AAX_SUCCESS; }
    AAX_Result AddPropertyWithIDArray(AAX_EProperty, const AAX_SPlugInIdentifierTriad*, uint32_t) override { return AAX_SUCCESS; }
    AAX_CBoolean GetPropertyWithIDArray(AAX_EProperty, const AAX_SPlugInIdentifierTriad**, uint32_t*) const override { return false; }
    IACFUnknown* GetIUnknown() override { return nullptr; }
    bool has(int p) const { return values.count(p) != 0; }
    int get(int p) const { return values.at(p); }
};

struct MidiNode {
    AAX_CFieldIndex field;
    AAX_EMIDINodeType type;
    std::string name;
    uint32_t mask;
};
struct Component final : AAX_IComponentDescriptor {
    std::vector<AAX_CFieldIndex> audioIn, audioOut, length, sideChain;
    std::vector<std::pair<AAX_CFieldIndex, uint32_t>> dataIn, priv;
    std::vector<MidiNode> midi;
    std::vector<std::pair<int32_t, std::string>> auxOutputs;
    std::vector<std::unique_ptr<Props>> maps;
    Props* processProps = nullptr;
    bool hasProc = false;
    AAX_Result Clear() override { return AAX_SUCCESS; }
    AAX_Result AddAudioIn(AAX_CFieldIndex f) override { audioIn.push_back(f); return AAX_SUCCESS; }
    AAX_Result AddAudioOut(AAX_CFieldIndex f) override { audioOut.push_back(f); return AAX_SUCCESS; }
    AAX_Result AddAudioBufferLength(AAX_CFieldIndex f) override { length.push_back(f); return AAX_SUCCESS; }
    AAX_Result AddSampleRate(AAX_CFieldIndex) override { return AAX_SUCCESS; }
    AAX_Result AddClock(AAX_CFieldIndex) override { return AAX_SUCCESS; }
    AAX_Result AddSideChainIn(AAX_CFieldIndex f) override { sideChain.push_back(f); return AAX_SUCCESS; }
    AAX_Result AddDataInPort(AAX_CFieldIndex f, uint32_t size, AAX_EDataInPortType) override { dataIn.push_back({f, size}); return AAX_SUCCESS; }
    // Like a host without auxiliary outputs: every stem is refused.
    static inline bool refuseAuxOutputs = false;
    AAX_Result AddAuxOutputStem(AAX_CFieldIndex, int32_t format, const char name[]) override {
        if (refuseAuxOutputs) return AAX_ERROR_UNIMPLEMENTED;
        auxOutputs.push_back({format, name});
        return AAX_SUCCESS;
    }
    AAX_Result AddPrivateData(AAX_CFieldIndex f, int32_t size, uint32_t) override { priv.push_back({f, static_cast<uint32_t>(size)}); return AAX_SUCCESS; }
    AAX_Result AddTemporaryData(AAX_CFieldIndex, uint32_t) override { return AAX_SUCCESS; }
    AAX_Result AddDmaInstance(AAX_CFieldIndex, AAX_IDma::EMode) override { return AAX_SUCCESS; }
    AAX_Result AddMeters(AAX_CFieldIndex, const AAX_CTypeID*, const uint32_t) override { return AAX_SUCCESS; }
    AAX_Result AddMIDINode(AAX_CFieldIndex f, AAX_EMIDINodeType t, const char name[], uint32_t mask) override {
        midi.push_back({f, t, name, mask});
        return AAX_SUCCESS;
    }
    AAX_Result AddReservedField(AAX_CFieldIndex, uint32_t) override { return AAX_SUCCESS; }
    AAX_IPropertyMap* NewPropertyMap() const override {
        auto* self = const_cast<Component*>(this);
        self->maps.push_back(std::make_unique<Props>());
        return self->maps.back().get();
    }
    AAX_IPropertyMap* DuplicatePropertyMap(AAX_IPropertyMap*) const override { return nullptr; }
    AAX_Result AddProcessProc_Native(AAX_CProcessProc, AAX_IPropertyMap* p, AAX_CInstanceInitProc, AAX_CBackgroundProc, AAX_CSelector*) override {
        hasProc = true;
        processProps = static_cast<Props*>(p);
        return AAX_SUCCESS;
    }
    AAX_Result AddProcessProc_TI(const char[], const char[], AAX_IPropertyMap*, const char[], const char[], AAX_CSelector*) override { return AAX_SUCCESS; }
    AAX_Result AddProcessProc(AAX_IPropertyMap*, AAX_CSelector*, int32_t) override { return AAX_SUCCESS; }
    const MidiNode* node(AAX_EMIDINodeType t) const {
        for (const auto& n : midi)
            if (n.type == t) return &n;
        return nullptr;
    }
};
struct Effect final : AAX_IEffectDescriptor {
    std::vector<std::unique_ptr<Component>> components, pending;
    std::vector<std::string> names;
    uint32_t categories = 0;
    std::vector<std::unique_ptr<Props>> maps;
    Props* properties = nullptr;
    bool createParameters = false, createGUI = false;
    AAX_IComponentDescriptor* NewComponentDescriptor() override {
        pending.push_back(std::make_unique<Component>());
        return pending.back().get();
    }
    AAX_Result AddComponent(AAX_IComponentDescriptor* c) override {
        for (auto it = pending.begin(); it != pending.end(); ++it)
            if (it->get() == c) {
                components.push_back(std::move(*it));
                pending.erase(it);
                return AAX_SUCCESS;
            }
        return AAX_ERROR_NULL_OBJECT;
    }
    AAX_Result AddName(const char* n) override { names.push_back(n); return AAX_SUCCESS; }
    AAX_Result AddCategory(uint32_t c) override { categories |= c; return AAX_SUCCESS; }
    AAX_Result AddCategoryBypassParameter(uint32_t, AAX_CParamID) override { return AAX_SUCCESS; }
    AAX_Result AddProcPtr(void*, AAX_CProcPtrID id) override {
        createParameters = createParameters || id == kAAX_ProcPtrID_Create_EffectParameters;
        createGUI = createGUI || id == kAAX_ProcPtrID_Create_EffectGUI;
        return AAX_SUCCESS;
    }
    AAX_IPropertyMap* NewPropertyMap() override {
        maps.push_back(std::make_unique<Props>());
        return maps.back().get();
    }
    AAX_Result SetProperties(AAX_IPropertyMap* p) override { properties = static_cast<Props*>(p); return AAX_SUCCESS; }
    AAX_Result AddResourceInfo(AAX_EResourceType, const char*) override { return AAX_SUCCESS; }
    AAX_Result AddMeterDescription(AAX_CTypeID, const char*, AAX_IPropertyMap*) override { return AAX_SUCCESS; }
    AAX_Result AddControlMIDINode(AAX_CTypeID, AAX_EMIDINodeType, const char[], uint32_t) override { return AAX_SUCCESS; }
};
struct Collection final : AAX_ICollection {
    std::vector<std::unique_ptr<Effect>> effects;
    std::vector<std::string> ids;
    std::vector<Effect*> added;
    std::string vendor;
    AAX_IEffectDescriptor* NewDescriptor() override {
        effects.push_back(std::make_unique<Effect>());
        return effects.back().get();
    }
    AAX_Result AddEffect(const char* id, AAX_IEffectDescriptor* e) override {
        ids.push_back(id);
        added.push_back(static_cast<Effect*>(e));
        return AAX_SUCCESS;
    }
    AAX_Result SetManufacturerName(const char* n) override { vendor = n; return AAX_SUCCESS; }
    AAX_Result AddPackageName(const char*) override { return AAX_SUCCESS; }
    AAX_Result SetPackageVersion(uint32_t) override { return AAX_SUCCESS; }
    AAX_IPropertyMap* NewPropertyMap() override { return nullptr; }
    AAX_Result SetProperties(AAX_IPropertyMap*) override { return AAX_SUCCESS; }
    AAX_Result GetHostVersion(uint32_t*) const override { return AAX_ERROR_UNIMPLEMENTED; }
    AAX_IDescriptionHost* DescriptionHost() override { return nullptr; }
    const AAX_IDescriptionHost* DescriptionHost() const override { return nullptr; }
    IACFDefinition* HostDefinition() const override { return nullptr; }
};
