function workbench_publish(report)
report.completed = true;
payload = unicode2native(jsonencode(report),'UTF-8');
file = fopen('result.json.part','w');
assert(file >= 0);
written = fwrite(file,payload,'uint8');
closed = fclose(file);
assert(written == numel(payload) && closed == 0);
assert(movefile('result.json.part','result.json'));
end
