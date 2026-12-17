FROM ghcr.io/cpeter1207/rpt-advanced-quality-debian13:latest
RUN apt-get update && apt-get install -y --no-install-recommends systemd \
    && rm -rf /var/lib/apt/lists/*
COPY quality-entrypoint.sh /usr/local/bin/rptadv-phone-quality-entrypoint
ENTRYPOINT ["/usr/local/bin/rptadv-phone-quality-entrypoint"]
CMD ["bash"]
