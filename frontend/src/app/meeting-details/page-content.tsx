"use client";
import { useState, useEffect, useRef, useCallback, useMemo } from 'react';
import { motion } from 'framer-motion';
import { invoke } from '@tauri-apps/api/core';
import { MeetingSummary, SummaryProcessResponse, Speaker, TranscriptSegmentData, SpeakerLabel } from '@/types';
import { useSidebar } from '@/components/Sidebar/SidebarProvider';
import Analytics from '@/lib/analytics';
import { toast } from 'sonner';
import { TranscriptPanel } from '@/components/MeetingDetails/TranscriptPanel';
import { SummaryPanel } from '@/components/MeetingDetails/SummaryPanel';
import { AudioPlayerRef } from '@/components/AudioPlayer';
import { SpeakerTagModal } from '@/components/SpeakerTagModal';
import { MeetingDetailsSplitView, type MeetingDetailsTab } from '@/components/MeetingDetails/MeetingDetailsSplitView';
import { ModelConfig } from '@/components/ModelSettingsModal';

// Custom hooks
import { useMeetingData } from '@/hooks/meeting-details/useMeetingData';
import { useSummaryGeneration } from '@/hooks/meeting-details/useSummaryGeneration';
import { useTemplates } from '@/hooks/meeting-details/useTemplates';
import { useCopyOperations } from '@/hooks/meeting-details/useCopyOperations';
import { useMeetingOperations } from '@/hooks/meeting-details/useMeetingOperations';
import { useConfig } from '@/contexts/ConfigContext';
import { useNotes } from '@/hooks/useNotes';

export default function PageContent({
  meeting,
  summaryData,
  initialSummary,
  shouldAutoGenerate = false,
  onAutoGenerateComplete,
  onMeetingUpdated,
  onRefetchTranscripts,
  // Pagination props for efficient transcript loading
  segments,
  hasMore,
  isLoadingMore,
  totalCount,
  loadedCount,
  onLoadMore,
}: {
  meeting: any;
  summaryData: MeetingSummary | null;
  initialSummary: SummaryProcessResponse | null;
  shouldAutoGenerate?: boolean;
  onAutoGenerateComplete?: () => void;
  onMeetingUpdated?: () => Promise<void>;
  onRefetchTranscripts?: () => Promise<void>;
  // Pagination props
  segments?: any[];
  hasMore?: boolean;
  isLoadingMore?: boolean;
  totalCount?: number;
  loadedCount?: number;
  onLoadMore?: () => void;
}) {
  console.log('📄 PAGE CONTENT: Initializing with data:', {
    meetingId: meeting.id,
    summaryDataKeys: summaryData ? Object.keys(summaryData) : null,
    transcriptsCount: meeting.transcripts?.length
  });

  // State
  const isRecording = false;
  const [activeTab, setActiveTab] = useState<MeetingDetailsTab>('transcript');

  // Notes hook - persistent markdown notes for this meeting
  const notes = useNotes({ meetingId: meeting.id });

  // Persist recording notes from sessionStorage (when navigating from recording page)
  useEffect(() => {
    const savedMarkdown = sessionStorage.getItem('recording_notes_markdown');
    const savedBlocksJson = sessionStorage.getItem('recording_notes_blocks');
    const recordingMeetingId = sessionStorage.getItem('current_recording_meeting_id');
    
    // Only persist if we have notes AND the recording has finished (recordingMeetingId is set).
    // Without a recordingMeetingId the recording is still in progress and the notes belong
    // to the *current* recording, not the meeting page being viewed – saving them here
    // would attach them to the wrong meeting (especially when the previous meeting has no notes).
    if (savedMarkdown && savedMarkdown.trim() && recordingMeetingId) {
      // Only persist to this page's meeting if it matches the recording that produced the notes
      if (recordingMeetingId !== meeting.id) {
        console.log('📝 Recording notes belong to meeting', recordingMeetingId, ', skipping save to', meeting.id);
        return;
      }

      console.log('📝 Found recording notes in sessionStorage, saving to DB...');
      let blocks: any[] | undefined;
      if (savedBlocksJson) {
        try {
          blocks = JSON.parse(savedBlocksJson);
        } catch { /* ignore parse errors */ }
      }

      const persistNotes = async () => {
        console.log('📝 Persisting recording notes to meeting:', recordingMeetingId);
        
        try {
          const saveSucceeded = await notes.saveNotes(savedMarkdown, blocks, recordingMeetingId);
          if (saveSucceeded) {
            console.log('✅ Recording notes persisted successfully to DB');
            console.log('📝 sessionStorage preserved for UI persistence - will be cleared on next recording');
          } else {
            console.warn('⚠️ Failed to persist recording notes, keeping sessionStorage data for retry');
          }
        } catch (error) {
          console.error('Error persisting recording notes:', error);
        }
      };

      persistNotes();
    }
  }, [meeting.id, notes.saveNotes]); // Only on mount / meeting change

  // Audio player state
  const [audioFilePath, setAudioFilePath] = useState<string | null>(null);
  const [currentPlaybackTime, setCurrentPlaybackTime] = useState<number>(0);
  const audioPlayerRef = useRef<AudioPlayerRef>(null);

  // Speaker tag modal state
  const [isSpeakerModalOpen, setIsSpeakerModalOpen] = useState(false);
  const [speakers, setSpeakers] = useState<Speaker[]>([]);
  const [playingSpeakerId, setPlayingSpeakerId] = useState<string | null>(null);
  const speakerSampleTimeoutRef = useRef<NodeJS.Timeout | null>(null);
  // Speaker labels mapping: segment_id -> { speaker_id, speaker_label }
  const [segmentSpeakerMap, setSegmentSpeakerMap] = useState<Record<string, { speakerId: string; speakerLabel: string }>>({});
  // Whether diarization is in progress
  const [isEnhancing, setIsEnhancing] = useState(false);

  // Ref to store the modal open function from SummaryGeneratorButtonGroup
  const openModelSettingsRef = useRef<(() => void) | null>(null);
  const autoSwitchedSummaryMeetingIdsRef = useRef(new Set<string>());
  const manuallySelectedTabMeetingIdsRef = useRef(new Set<string>());
  const autoGenerationStartedMeetingIdRef = useRef<string | null>(null);

  // Sidebar context
  const { serverAddress } = useSidebar();

  // Get model config and auto-update setting from ConfigContext
  const { modelConfig, setModelConfig, isModelConfigLoading, autoUpdateMeetingName } = useConfig();

  // Custom hooks
  const meetingData = useMeetingData({ meeting, summaryData, onMeetingUpdated });
  const templates = useTemplates();

  // Callback to register the modal open function
  const handleRegisterModalOpen = (openFn: () => void) => {
    console.log('📝 Registering modal open function in PageContent');
    openModelSettingsRef.current = openFn;
  };

  // Callback to trigger modal open (called from error handler)
  const handleOpenModelSettings = () => {
    console.log('🔔 Opening model settings from PageContent');
    if (openModelSettingsRef.current) {
      openModelSettingsRef.current();
    } else {
      console.warn('⚠️ Modal open function not yet registered');
    }
  };

  // Save model config to backend database and sync via event
  const handleSaveModelConfig = async (config?: ModelConfig) => {
    if (!config) return;
    try {
      await invoke('api_save_model_config', {
        provider: config.provider,
        model: config.model,
        whisperModel: config.whisperModel,
        apiKey: config.apiKey ?? null,
        ollamaEndpoint: config.ollamaEndpoint ?? null,
      });

      // Emit event so ConfigContext and other listeners stay in sync
      const { emit } = await import('@tauri-apps/api/event');
      await emit('model-config-updated', config);

      toast.success('Model settings saved successfully');
    } catch (error) {
      console.error('Failed to save model config:', error);
      toast.error('Failed to save model settings');
    }
  };

  const summaryGeneration = useSummaryGeneration({
    initialSummary,
    meeting,
    transcripts: meetingData.transcripts,
    modelConfig: modelConfig,
    isModelConfigLoading,
    selectedTemplate: templates.selectedTemplate,
    onMeetingUpdated,
    updateMeetingTitle: meetingData.updateMeetingTitle,
    setAiSummary: meetingData.setAiSummary,
    onOpenModelSettings: handleOpenModelSettings,
    autoUpdateMeetingName: autoUpdateMeetingName,
  });

  // The summarizer reads the notes from the database, so save the last edits before every run
  const { flushNotes } = notes;
  const { handleGenerateSummary, handleRegenerateSummary } = summaryGeneration;
  const saveNotesBeforeSummary = useCallback(async () => {
    if (!(await flushNotes())) {
      toast.warning('Could not save your latest notes', {
        description: 'The summary uses the last saved version of your notes.',
      });
    }
  }, [flushNotes]);

  const generateSummaryWithNotes = useCallback(async () => {
    await saveNotesBeforeSummary();
    await handleGenerateSummary();
  }, [saveNotesBeforeSummary, handleGenerateSummary]);

  const regenerateSummaryWithNotes = useCallback(async () => {
    await saveNotesBeforeSummary();
    await handleRegenerateSummary();
  }, [saveNotesBeforeSummary, handleRegenerateSummary]);

  const copyOperations = useCopyOperations({
    meeting,
    transcripts: meetingData.transcripts,
    meetingTitle: meetingData.meetingTitle,
    aiSummary: meetingData.aiSummary,
    blockNoteSummaryRef: meetingData.blockNoteSummaryRef,
  });

  const meetingOperations = useMeetingOperations({
    meeting,
  });

  // Track page view
  useEffect(() => {
    Analytics.trackPageView('meeting_details');
  }, []);

  // Load persisted speaker labels when meeting loads
  useEffect(() => {
    const loadPersistedSpeakers = async () => {
      console.log('🎤 [SpeakerLoad] Loading persisted speaker labels for meeting:', meeting.id);
      
      try {
        // Load persisted speaker labels from database
        const speakerLabels = await invoke<SpeakerLabel[]>('load_persisted_speaker_labels', { 
          meetingId: meeting.id 
        });
        
        if (speakerLabels.length > 0) {
          console.log('🎤 [SpeakerLoad] ✅ Found', speakerLabels.length, 'persisted speaker labels');
          
          // Build segment -> speaker mapping
          const newSegmentSpeakerMap: Record<string, { speakerId: string; speakerLabel: string }> = {};
          speakerLabels.forEach(label => {
            newSegmentSpeakerMap[label.segmentId] = {
              speakerId: label.speakerId,
              speakerLabel: label.speakerLabel,
            };
          });
          setSegmentSpeakerMap(newSegmentSpeakerMap);
          
          // Also load speakers for the modal
          const detectedSpeakers = await invoke<Speaker[]>('get_meeting_speakers', { meetingId: meeting.id });
          if (detectedSpeakers.length > 0) {
            setSpeakers(detectedSpeakers);
          }
        } else {
          console.log('🎤 [SpeakerLoad] No persisted speaker labels found');
        }
      } catch (err) {
        console.log('🎤 [SpeakerLoad] Could not load speaker labels:', err);
        // Not an error - just means no diarization was done yet
      }
    };

    loadPersistedSpeakers();
  }, [meeting.id]);

  // Load audio file path for the meeting
  useEffect(() => {
    const loadAudioPath = async () => {
      console.log('🎵 [AudioLoad] Starting audio path lookup...');
      console.log('🎵 [AudioLoad] Meeting folder_path:', meeting.folder_path);
      console.log('🎵 [AudioLoad] Meeting ID:', meeting.id);
      
      if (!meeting.folder_path) {
        console.warn('🎵 [AudioLoad] No folder_path available for meeting');
        setAudioFilePath(null);
        return;
      }
      
      try {
        console.log('🎵 [AudioLoad] Invoking get_meeting_audio_path with:', meeting.folder_path);
        const path = await invoke<string | null>('get_meeting_audio_path', {
          meetingFolder: meeting.folder_path
        });
        
        if (path) {
          console.log('🎵 [AudioLoad] ✅ Found audio file:', path);
        } else {
          console.log('🎵 [AudioLoad] ⚠️ No audio file found in folder');
        }
        
        setAudioFilePath(path);
      } catch (err) {
        console.error('🎵 [AudioLoad] ❌ Error getting audio path:', err);
        setAudioFilePath(null);
      }
    };

    loadAudioPath();
  }, [meeting.folder_path, meeting.id]);

  // Handle transcript segment click - seek audio to that time
  const handleSegmentClick = useCallback((audioStartTime: number) => {
    console.log('🎵 Seeking to:', audioStartTime);
    audioPlayerRef.current?.seekTo(audioStartTime);
  }, []);

  // Handle audio time update
  const handleAudioTimeUpdate = useCallback((time: number) => {
    setCurrentPlaybackTime(time);
  }, []);

  // Speaker enhancement handlers
  const handleFullEnhance = useCallback(async () => {
    console.log('🎤 Full enhance (re-transcribe with diarization) requested');
    setIsEnhancing(true);
    
    // Show initial toast to indicate processing has started
    toast.info('Analyzing speakers... This may take a few minutes for long recordings.');
    
    try {
      // Call diarization API - this returns speaker labels for all segments
      const speakerLabelsResult = await invoke<SpeakerLabel[]>('retranscribe_with_diarization', { meetingId: meeting.id });
      
      console.log('✅ Diarization complete:', speakerLabelsResult.length, 'segments labeled');
      
      // Build segment -> speaker mapping
      const newSegmentSpeakerMap: Record<string, { speakerId: string; speakerLabel: string }> = {};
      speakerLabelsResult.forEach(label => {
        newSegmentSpeakerMap[label.segmentId] = {
          speakerId: label.speakerId,
          speakerLabel: label.speakerLabel,
        };
      });
      setSegmentSpeakerMap(newSegmentSpeakerMap);
      
      // Fetch the detected speakers for the modal
      const detectedSpeakers = await invoke<Speaker[]>('get_meeting_speakers', { meetingId: meeting.id });
      setSpeakers(detectedSpeakers);
      
      toast.success(`Speaker detection complete! Found ${detectedSpeakers.length} speakers.`);
    } catch (err) {
      console.error('Failed to retranscribe with diarization:', err);
      const errorMessage = err instanceof Error ? err.message : String(err);
      
      // Show specific error messages for common issues
      if (errorMessage.includes('Backend server not running') || errorMessage.includes('port 5167')) {
        toast.error('Backend server not running. Please start the Meetily backend service.');
      } else if (errorMessage.includes('Hugging Face token') || errorMessage.includes('HF_TOKEN')) {
        toast.error('Please configure your Hugging Face token in Settings → Speakers.');
      } else if (errorMessage.includes('model') && errorMessage.includes('load')) {
        toast.error('Please load the diarization model in Settings → Speakers first.');
      } else if (errorMessage.includes('pyannote') || errorMessage.includes('dependencies')) {
        toast.error('Speaker diarization requires pyannote.audio. Please install dependencies.');
      } else if (errorMessage.includes('AudioMetaData') || errorMessage.includes('torchaudio')) {
        toast.error('Dependency version mismatch. Please reinstall: pip install torch<2.6 torchaudio<2.6');
      } else {
        toast.error(`Speaker detection failed: ${errorMessage}`);
      }
    } finally {
      setIsEnhancing(false);
    }
  }, [meeting.id]);

  const handleQuickLabel = useCallback(async () => {
    console.log('🏷️ Quick label (open speaker tag modal) requested');
    try {
      // Fetch existing speakers from backend
      const existingSpeakers = await invoke<Speaker[]>('get_meeting_speakers', { meetingId: meeting.id });
      
      if (existingSpeakers.length === 0) {
        // No speakers detected yet - show message
        toast.info('No speakers detected. Run "Full enhance" first to detect speakers.');
        return;
      }
      
      setSpeakers(existingSpeakers);
      setIsSpeakerModalOpen(true);
    } catch (err) {
      console.error('Failed to get meeting speakers:', err);
      toast.error('Failed to load speakers.');
    }
  }, [meeting.id]);

  const handleTagClick = useCallback(() => {
    console.log('🏷️ Tag button clicked - opening speaker modal');
    handleQuickLabel();
  }, [handleQuickLabel]);

  const handleSaveSpeakers = useCallback(async (updatedSpeakers: Speaker[]) => {
    console.log('💾 Saving speaker labels:', updatedSpeakers);
    try {
      // Call backend to update labels and get back updated segment mappings
      const updatedLabels = await invoke<SpeakerLabel[]>('update_speaker_labels', {
        meetingId: meeting.id,
        speakers: updatedSpeakers,
      });
      
      setSpeakers(updatedSpeakers);
      
      // Update segment -> speaker mapping with new labels
      const newSegmentSpeakerMap: Record<string, { speakerId: string; speakerLabel: string }> = {};
      updatedLabels.forEach(label => {
        newSegmentSpeakerMap[label.segmentId] = {
          speakerId: label.speakerId,
          speakerLabel: label.speakerLabel,
        };
      });
      setSegmentSpeakerMap(newSegmentSpeakerMap);
      
      console.log('✅ Speaker labels updated');
      toast.success('Speaker names saved!');
    } catch (err) {
      console.error('Failed to save speaker labels:', err);
      toast.error('Failed to save speaker names. Please try again.');
    }
  }, [meeting.id]);

  const handlePlaySpeakerSample = useCallback(async (speaker: Speaker) => {
    console.log('▶️ Playing sample for speaker:', speaker.label);
    
    // Clear any existing timeout
    if (speakerSampleTimeoutRef.current) {
      clearTimeout(speakerSampleTimeoutRef.current);
      speakerSampleTimeoutRef.current = null;
    }
    
    if (playingSpeakerId === speaker.id) {
      // Stop playback
      setPlayingSpeakerId(null);
      audioPlayerRef.current?.pause();
      return;
    }
    
    // Get sample audio start time and seek to it
    const sampleStart = speaker.sampleAudioStart ?? 0;
    audioPlayerRef.current?.seekTo(sampleStart);
    // Start playback
    audioPlayerRef.current?.play();
    setPlayingSpeakerId(speaker.id);
    
    // Auto-stop after 5 seconds
    speakerSampleTimeoutRef.current = setTimeout(() => {
      setPlayingSpeakerId(null);
      audioPlayerRef.current?.pause();
      speakerSampleTimeoutRef.current = null;
    }, 5000);
  }, [playingSpeakerId]);

  // Cleanup speaker sample timeout on unmount
  useEffect(() => {
    return () => {
      if (speakerSampleTimeoutRef.current) {
        clearTimeout(speakerSampleTimeoutRef.current);
      }
    };
  }, []);

  // Enhanced segments with speaker labels applied
  const enhancedSegments = useMemo(() => {
    if (!segments) return undefined;
    
    // Apply speaker labels from diarization results
    return segments.map(segment => {
      // Check if we have speaker info for this segment from diarization cache
      const speakerInfo = segmentSpeakerMap[segment.id];
      
      if (speakerInfo) {
        return {
          ...segment,
          speaker_id: speakerInfo.speakerId,
          speaker_label: speakerInfo.speakerLabel,
        };
      }
      
      // Check if segment already has speaker info from database
      if (segment.speaker_id && segment.speaker_label) {
        return segment;
      }
      
      // No speaker info - will show "Guest"
      return segment;
    });
  }, [segments, segmentSpeakerMap]);

  // Auto-switch to summary tab once summary is available
  useEffect(() => {
    if (
      (meetingData.aiSummary || summaryGeneration.summaryStatus === 'completed')
      && !autoSwitchedSummaryMeetingIdsRef.current.has(meeting.id)
      && !manuallySelectedTabMeetingIdsRef.current.has(meeting.id)
    ) {
      autoSwitchedSummaryMeetingIdsRef.current.add(meeting.id);
      setActiveTab('summary');
    }
  }, [meeting.id, meetingData.aiSummary, summaryGeneration.summaryStatus]);

  // Auto-generate only after the model configuration has settled.
  useEffect(() => {
    if (
      !shouldAutoGenerate
      || summaryGeneration.summaryStatus !== 'idle'
      || isModelConfigLoading
      || meetingData.transcripts.length === 0
      || autoGenerationStartedMeetingIdRef.current === meeting.id
    ) {
      return;
    }

    autoGenerationStartedMeetingIdRef.current = meeting.id;
    console.log(`🤖 Auto-generating summary with ${modelConfig.provider}/${modelConfig.model}...`);
    onAutoGenerateComplete?.();
    void generateSummaryWithNotes();
  }, [
    shouldAutoGenerate,
    meeting.id,
    meetingData.transcripts.length,
    isModelConfigLoading,
    modelConfig.provider,
    modelConfig.model,
    generateSummaryWithNotes,
    summaryGeneration.summaryStatus,
    onAutoGenerateComplete,
  ]);

  return (
    <motion.div
      initial={{ opacity: 0, y: 20 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.3, ease: 'easeOut' }}
      className="flex flex-col h-screen min-w-0 bg-gray-50"
    >
      <div className="flex flex-1 min-w-0 overflow-hidden">
        <MeetingDetailsSplitView
          activeTab={activeTab}
          onTabChange={(tab) => {
            manuallySelectedTabMeetingIdsRef.current.add(meeting.id);
            setActiveTab(tab);
          }}
          transcript={
            <TranscriptPanel
              transcripts={meetingData.transcripts}
              onCopyTranscript={copyOperations.handleCopyTranscript}
              onOpenMeetingFolder={meetingOperations.handleOpenMeetingFolder}
              isRecording={isRecording}
              disableAutoScroll={true}
              usePagination={true}
              segments={enhancedSegments}
              hasMore={hasMore}
              isLoadingMore={isLoadingMore}
              totalCount={totalCount}
              loadedCount={loadedCount}
              onLoadMore={onLoadMore}
              onSegmentClick={audioFilePath ? handleSegmentClick : undefined}
              currentPlaybackTime={currentPlaybackTime}
              audioFilePath={audioFilePath}
              audioPlayerRef={audioPlayerRef}
              onAudioTimeUpdate={handleAudioTimeUpdate}
              onFullEnhance={handleFullEnhance}
              onQuickLabel={handleQuickLabel}
              onTagClick={handleTagClick}
              isEnhancing={isEnhancing}
              meetingId={meeting.id}
              meetingFolderPath={meeting.folder_path}
              hasAudioFile={!!audioFilePath}
              onRefetchTranscripts={onRefetchTranscripts}
            />
          }
          summary={
            <SummaryPanel
              meeting={meeting}
              meetingTitle={meetingData.meetingTitle}
              summaryRef={meetingData.blockNoteSummaryRef}
              isSaving={meetingData.isSaving}
              isSummaryDirty={meetingData.isSummaryDirty}
              onSaveAll={meetingData.saveAllChanges}
              onCopySummary={copyOperations.handleCopySummary}
              onCopySummaryMarkdown={copyOperations.handleCopySummaryMarkdown}
              onCopySummaryHTML={copyOperations.handleCopySummaryHTML}
              onOpenFolder={meetingOperations.handleOpenMeetingFolder}
              aiSummary={meetingData.aiSummary}
              summaryStatus={summaryGeneration.summaryStatus}
              transcripts={meetingData.transcripts}
              modelConfig={modelConfig}
              setModelConfig={setModelConfig}
              onSaveModelConfig={handleSaveModelConfig}
              onGenerateSummary={generateSummaryWithNotes}
              onStopGeneration={summaryGeneration.handleStopGeneration}
              onSaveSummary={meetingData.handleSaveSummary}
              onSummaryChange={meetingData.handleSummaryChange}
              onDirtyChange={meetingData.setIsSummaryDirty}
              summaryError={summaryGeneration.summaryError}
              onRegenerateSummary={regenerateSummaryWithNotes}
              getSummaryStatusMessage={summaryGeneration.getSummaryStatusMessage}
              availableTemplates={templates.availableTemplates}
              selectedTemplate={templates.selectedTemplate}
              onTemplateSelect={templates.handleTemplateSelection}
              isModelConfigLoading={isModelConfigLoading}
              onOpenModelSettings={handleRegisterModalOpen}
              notesMarkdown={notes.notesMarkdown}
              notesBlocks={notes.notesBlocks}
              notesIsLoading={notes.isLoading}
              notesIsSaving={notes.isSaving}
              notesIsDirty={notes.isDirty}
              onNotesChange={notes.updateNotes}
            />
          }
        />
      </div>
      
      {/* Speaker Tag Modal */}
      <SpeakerTagModal
        isOpen={isSpeakerModalOpen}
        onClose={() => setIsSpeakerModalOpen(false)}
        speakers={speakers}
        onSaveSpeakers={handleSaveSpeakers}
        onPlaySample={handlePlaySpeakerSample}
        playingSpeakerId={playingSpeakerId}
      />
    </motion.div>
  );
}
